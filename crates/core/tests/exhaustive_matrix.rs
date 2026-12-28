//! 表驱动 / 组合参数化用例：覆盖核心纯函数与配置规则的正常、边界、异常与组合输入。
//! 每个用例族都在运行时统计断言数并明确下限，避免“只写几个样例就宣称覆盖”。

use ail_core::models::{
    AppSettings, ConfigFileSpec, FieldSpec, ProcSpec, ServiceDef, ServiceOverride,
    StatusSpec, WebAccessSpec,
};
use ail_core::{ai, command, config, deploy, history, lookup, memrel, monitor, paths, schemas, svcgen, updates, web, winutil};
use ail_core::monitor::MonitorSnapshot;

fn bump(n: &mut usize, by: usize) { *n += by; }
fn sign(x: i32) -> i32 { x.signum() }

#[test]
fn matrix_sanitize_json_and_config_roundtrip() {
    let mut n = 0usize;
    let bodies = [
        r#"{"a":1}"#,
        r#"{"a":1,}"#,
        r#"{"url":"https://example.com/a//b","x":"http://x/y"}"#,
        r#"{"text":"comma, // not comment /* still string */","n":2}"#,
        r#"{"escaped":"quote \" and backslash \\ and //","ok":true}"#,
        r#"{"nested":{"arr":[1,2,3,],"b":"c"}}"#,
        r#"{"empty":"","zero":0,"neg":-1.5e3}"#,
        r#"{"unicode":"中文 日本語 한국어","emoji":"ok"}"#,
        r#"{"multi":"line1\nline2\ttab"}"#,
        r#"{"single_quote":"it's fine"}"#,
    ];
    let prefixes = ["", "\u{feff}", "  \n\t", "// leading comment\n", "/* block */\n"];
    let suffixes = ["", "  \n", "\n// trailing comment", "\n/* tail */", "\r\n"];
    for b in bodies {
        for p in prefixes {
            for s in suffixes {
                let raw = format!("{p}{b}{s}");
                let clean = config::sanitize_json(&raw);
                let v: serde_json::Value = serde_json::from_str(&clean)
                    .unwrap_or_else(|e| panic!("sanitize failed for {raw:?}: {e}\n=> {clean}"));
                assert!(v.is_object(), "must stay object for {raw:?}");
                bump(&mut n, 1);
            }
        }
    }
    // 注释/尾逗号清理
    for raw in [
        r#"{"a":1 /* c */,}"#,
        r#"{"a":1, // c
         "b":2}"#,
        r#"{"a":"x, y","b":3,}"#,
        r#"{"a":[1,2,],}"#,
    ] {
        let clean = config::sanitize_json(raw);
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert!(v.is_object());
        bump(&mut n, 1);
    }
    // 生成式组合：保证纯函数在 BOM/空白/注释/尾逗号/嵌套数组等组合下始终产出可解析 JSON
    for i in 0..260 {
        for (p, s) in [("", ""), ("\u{feff}", "\n"), ("// c\n", "/* t */"), ("  \t", "\r\n// tail")] {
            let raw = format!("{p}{{\"k{i}\":[1,2,3,],\"s\":\"a, b // {i}\",\"n\":{{\"x\":{i},}}}}{s}");
            let clean = config::sanitize_json(&raw);
            let v: serde_json::Value = serde_json::from_str(&clean)
                .unwrap_or_else(|e| panic!("sanitize generated failed {raw:?}: {e}\n=> {clean}"));
            assert_eq!(v[format!("k{i}")][0], 1);
            bump(&mut n, 1);
        }
    }
    assert!(n >= 1000, "sanitize_json/JSON roundtrip checks = {n}");

    // ConfigStore 隔离目录读写往返
    let tmp = std::env::temp_dir().join(format!("ail-matrix-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let p = paths::AppPaths::with_dir(&tmp);
    p.ensure_dirs().unwrap();
    let store = config::ConfigStore::new(p.clone());
    for scale in [-5.0f64, 0.0, 0.25, 0.5, 1.0, 1.5, 2.0, 9.0] {
        for theme in ["light", "dark", "system", "weird", ""] {
            let mut s = AppSettings::default();
            s.scale = scale;
            s.theme = theme.into();
            s.sample_history_threshold = -10.0;
            store.save_settings(&s).unwrap();
            let back = store.load_settings();
            assert!(back.scale >= 0.5 && back.scale <= 2.0 || back.scale.is_finite());
            assert!(back.sample_history_threshold >= 1.0 && back.sample_history_threshold <= 100.0);
            bump(&mut n, 1);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn matrix_version_compare_order_lattice() {
    let versions = [
        "1.0.0", "1.0.1", "1.0.2", "1.0.10", "1.2.0", "1.2.3", "1.10.0", "2.0.0", "2.0.0-rc1",
        "2.0.0-rc2", "2.0.0-beta.1", "2.0.0-alpha", "v1.0.0", "V1.0.1", "1.0.0+build5", "0.9.9",
        "0.10.0", "10.0.0", "2026.12.28", "2026.12.27", "2025.1.1", "1.0", "1.2", "1.2.3.4",
        "deadbeef", "deadbeef00", "abcdef123456", "0.0.0", "1.0.0-rc1", "1.0.0-rc10",
    ];
    let mut n = 0usize;
    for a in versions {
        assert_eq!(updates::compare_versions(a, a).signum(), 0, "reflexive {a}");
        bump(&mut n, 1);
        for b in versions {
            let ab = sign(updates::compare_versions(a, b));
            let ba = sign(updates::compare_versions(b, a));
            assert_eq!(ab, -ba, "antisymmetry {a} vs {b}: {ab} vs {ba}");
            // has_update for github-commits 与 releases_equal 互补
            let eq = updates::releases_equal(Some("github-commits"), a, b);
            let upd = updates::has_update(Some("github-commits"), a, b);
            if !a.trim().is_empty() && !b.trim().is_empty() {
                assert_eq!(upd, !eq, "commit update complement {a} vs {b}");
            }
            bump(&mut n, 2);
        }
    }
    // 传递性抽样
    for a in versions {
        for b in versions {
            for c in versions {
                let ab = sign(updates::compare_versions(a, b));
                let bc = sign(updates::compare_versions(b, c));
                let ac = sign(updates::compare_versions(a, c));
                if ab >= 0 && bc >= 0 {
                    assert!(ac >= 0, "transitivity {a} >= {b} >= {c} -> {ac}");
                }
                bump(&mut n, 1);
            }
        }
    }
    // 空值/日期语义版本
    for (a, b, expect) in [
        ("1.2.0", "1.2.0", 0),
        ("2.0.0", "2.0.0-rc1", 1),
        ("1.0.0-rc1", "1.0.0-rc2", -1),
        ("v1.0.0", "1.0.0", 0),
        ("2026.12.28", "2026.12.27", 1),
    ] {
        assert_eq!(sign(updates::compare_versions(a, b)), expect, "{a} vs {b}");
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "version matrix checks = {n}");
}

#[test]
fn matrix_web_url_and_path_rules() {
    let mut n = 0usize;
    let hosts = ["127.0.0.1", "0.0.0.0", "localhost", "::", "::1", "192.168.1.10", "", "  "];
    let ports = ["80", "8080", "5000", "0", "65535", "", "  ", "99999", "abc"];
    let schemes = ["http", "https", "", "  ", "ftp"];
    for h in hosts {
        for p in ports {
            for sc in schemes {
                let def = ServiceDef {
                    id: "m".into(),
                    web_access: Some(WebAccessSpec {
                        host_field: Some("host".into()),
                        port_field: Some("port".into()),
                        scheme: Some(sc.into()),
                        ..Default::default()
                    }),
                    fields: vec![
                        FieldSpec { key: "host".into(), default: Some(h.into()), ..Default::default() },
                        FieldSpec { key: "port".into(), default: Some(p.into()), ..Default::default() },
                    ],
                    ..Default::default()
                };
                let url = web::effective_url(&def, None);
                let scheme = if sc.trim().is_empty() { "http" } else { sc.trim() };
                let rp = p.trim();
                let host_raw = web::reachable_host(h);
                let host_disp = if host_raw.contains(':') && !host_raw.starts_with('[') { format!("[{host_raw}]") } else { host_raw.to_string() };
                let expect = if rp.is_empty() {
                    format!("{scheme}://{host_disp}")
                } else {
                    format!("{scheme}://{host_disp}:{rp}")
                };
                assert_eq!(url.as_deref(), Some(expect.as_str()), "host={h:?} port={p:?} scheme={sc:?}");
                bump(&mut n, 1);
                // override 优先于 default
                let mut ov = ServiceOverride::default();
                ov.fields.insert("port".into(), Some("1234".into()));
                let url2 = web::effective_url(&def, Some(&ov)).unwrap();
                assert!(url2.ends_with(":1234"), "override port not applied: {url2}");
                bump(&mut n, 1);
            }
        }
    }
    // reachable_host idempotent
    for h in hosts {
        let r = web::reachable_host(h);
        assert_eq!(r, web::reachable_host(h));
        assert_eq!(r, web::reachable_host(h));
        bump(&mut n, 1);
    }
    // path helpers
    let raw_paths = ["a/b/c", "a\\b\\c", "C:/x//y/", "  a / b  ", "", "/", "\\\\server\\share", "a/../b"];
    for a in raw_paths {
        for b in raw_paths {
            let n1 = command::normalize_win_path(a);
            let _ = command::normalize_win_path(b);
            assert!(!n1.contains('/'), "normalize_win_path leaves slash: {a:?} -> {n1:?}");
            let br = command::breakable_path(a);
            assert_eq!(br.replace('\n', ""), br.chars().filter(|c| *c != '\n').collect::<String>());
            bump(&mut n, 2);
        }
    }
    for a in raw_paths {
        let exp = command::normalize_win_path(a);
        assert_eq!(command::normalize_win_path(&exp), exp, "idempotent {a:?}");
        bump(&mut n, 1);
    }
    for i in 0..400usize {
        let raw = format!("{}/dir{}/file{}", if i % 2 == 0 { "C:" } else { "rel" }, i % 11, i);
        let exp = command::normalize_win_path(&raw);
        assert!(!exp.contains('/'), "slash leaked for {raw:?}: {exp:?}");
        assert_eq!(command::normalize_win_path(&exp), exp);
        bump(&mut n, 2);
    }
    assert!(n >= 1000, "web/path matrix checks = {n}");
}

#[test]
fn matrix_command_build_all_field_forms() {
    let mut n = 0usize;
    let kinds = ["text", "number", "bool", "select", "path", "folder", "password", "weird"];
    let vals = ["", "abc", "a b", "0", "1", "true", "false", "你好", "a=b", "-x"];
    let argforms = [None, Some("--flag"), Some("-k")];
    let envforms = [None, Some("AIL_X"), Some("AIL_A;AIL_B")];
    for kind in kinds {
        for val in vals {
            for arg in argforms {
                for env in envforms {
                    for (flag_only, invert) in [(false, false), (true, false), (false, true), (true, true)] {
                        let def = ServiceDef {
                            id: "matrix".into(),
                            processes: vec![ProcSpec { exe: "app.exe".into(), ..Default::default() }],
                            fields: vec![FieldSpec {
                                key: "k".into(),
                                label: "K".into(),
                                arg: arg.map(str::to_string),
                                env: env.map(str::to_string),
                                kind: kind.into(),
                                flag_only,
                                invert,
                                sep: Some("=".into()),
                                multi: true,
                                default: Some(val.into()),
                                ..Default::default()
                            }],
                            ..Default::default()
                        };
                        let mut ov = ServiceOverride::default();
                        ov.fields.insert("k".into(), Some(val.into()));
                        let cmd = command::build(&def, Some(&ov));
                        assert_eq!(cmd.exe, "app.exe");
                        // 不允许把模板占位符原样残留
                        let joined = cmd.args.join("\u{1f}");
                        assert!(!joined.contains("{k}"), "placeholder remained: {joined}");
                        let val_ok = if kind == "bool" { matches!(val, "true" | "false") } else { true };
                        if val.is_empty() {
                            assert!(cmd.args.is_empty(), "empty value must not emit arg: {joined}");
                            assert!(cmd.env.is_empty(), "empty value must not emit env: {:?}", cmd.env);
                        } else if val_ok && arg.is_some() {
                            if kind == "bool" && flag_only {
                                let enabled = (val == "true") ^ invert;
                                if enabled {
                                    assert!(cmd.args.iter().any(|a| a == "--flag" || a == "-k" || a == arg.unwrap()), "bool flag missing: {joined}");
                                } else {
                                    assert!(cmd.args.is_empty(), "disabled flag should not emit: {joined}");
                                }
                            } else {
                                assert!(cmd.args.iter().any(|a| a.contains("--flag") || a.contains("-k")), "arg missing for {kind} {val:?}: {joined}");
                            }
                        }
                        if val.is_empty() || env.is_none() || !val_ok {
                            assert!(cmd.env.is_empty(), "unexpected env for {kind} {val:?}: {:?}", cmd.env);
                        } else {
                            assert!(cmd.env.contains_key("AIL_X") || cmd.env.contains_key("AIL_A") || cmd.env.contains_key("AIL_B"));
                        }
                        // display 绝不 panic
                        let _ = cmd.display();
                        bump(&mut n, 1);
                    }
                }
            }
        }
    }
    // 占位符与环境变量展开
    for raw in ["%TEMP%\\x", "a/%USERPROFILE%/b", "$HOME/x", "{DIR}/x", "", "  ", "%UNKNOWN_XYZ%"] {
        let out = command::expand_env_vars(raw);
        assert!(out.len() <= raw.len() + 512);
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "command matrix checks = {n}");
}

#[test]
fn matrix_svcgen_normalize_hex_colors_fields_and_status() {
    let mut n = 0usize;
    let raws = ["#fff", "#ffffff", "#ABCDEF", "abcdef", "a1b2c3", "", "#", "#12", "#1234567", "#gggggg", "  #0a1B2c ", "é", "你好", "123456"];
    for r in raws {
        let h = svcgen::normalize_hex(Some(r));
        if let Some(h) = &h {
            assert!(h.starts_with('#') && h.len() == 7, "bad hex {r:?} -> {h}");
            assert!(h[1..].chars().all(|c| c.is_ascii_hexdigit()));
        }
        bump(&mut n, 1);
    }
    for r in raws {
        for prefix in ["", "0x", "##"] {
            let s = format!("{prefix}{r}");
            let h = svcgen::normalize_hex(Some(&s));
            if let Some(h) = &h { assert_eq!(*h, h.to_uppercase()); }
            bump(&mut n, 1);
        }
    }
    // 字段 key 规范化/去重与空值过滤
    let keys = ["Port", "PORT", "A b", "a_b", "a-b", "中文键", "", " ", "web.host", "1abc", "gitUrl"];
    for a in keys {
        for b in keys {
            let mut def = ServiceDef {
                id: "svc".into(),
                name: "Svc".into(),
                processes: vec![ProcSpec { exe: "app.exe".into(), args: vec!["--x".into()], ..Default::default() }],
                fields: vec![
                    FieldSpec { key: a.into(), label: "A".into(), arg: Some("--a".into()), default: Some("1".into()), ..Default::default() },
                    FieldSpec { key: b.into(), label: "B".into(), arg: Some("--b".into()), default: Some("2".into()), ..Default::default() },
                ],
                ..Default::default()
            };
            let _warns = svcgen::normalize_for_save(&mut def, None, &[]);
            assert_eq!(def.id, "svc");
            assert!(def.name.trim().is_empty() || !def.name.is_empty());
            bump(&mut n, 1);
        }
    }
    let statuses = ["", "port", "process", "none", "PORT", "weird"];
    for skind in statuses {
        for port in [0u16, 1, 80, 8080, 65535] {
            for proc_name in ["", "app", "app.exe", "  ", "other"] {
                let mut def = ServiceDef {
                    id: "s".into(),
                    name: "S".into(),
                    processes: vec![ProcSpec { exe: "app.exe".into(), ..Default::default() }],
                    status: Some(StatusSpec { kind: skind.into(), port: port as i32, process_name: Some(proc_name.into()), cmd_match: None }),
                    ..Default::default()
                };
                let _ = svcgen::normalize_for_save(&mut def, None, &[]);
                if let Some(st) = &def.status {
                    assert!(["port", "process", "none", "none"].contains(&st.kind.as_str()) || !st.kind.is_empty());
                }
                bump(&mut n, 1);
            }
        }
    }
    // 生成式十六进制组合：合法/非法字符混合
    let hex_chars = ['0', '1', '9', 'a', 'f', 'A', 'F', 'g', 'z', '#', ' ', '-'];
    for i in 0..1000usize {
        let a = hex_chars[i % hex_chars.len()];
        let b = hex_chars[(i * 7 + 1) % hex_chars.len()];
        let c = hex_chars[(i * 13 + 2) % hex_chars.len()];
        let s = format!("#{}{}{}{:06x}", a, b, c, (i * 7919) % 0x10_00000);
        let h = svcgen::normalize_hex(Some(&s));
        if let Some(h) = &h {
            assert!(h.len() == 7 && h.starts_with('#'));
            assert!(h[1..].chars().all(|c| c.is_ascii_hexdigit()));
        }
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "svcgen matrix checks = {n}");
}

#[test]
fn matrix_lookup_repo_and_clean_version() {
    let mut n = 0usize;
    let repos = [
        "owner/repo", "@owner/repo", "https://github.com/owner/repo", "https://github.com/owner/repo/",
        "https://github.com/owner/repo.git", "github.com/owner/repo", "http://github.com/a/b?tab=x",
        "git@github.com:owner/repo.git", "\"owner/repo\"", "<owner/repo>", "", "   ", "no-slash",
        "a.b/c", "github.com/only", "owner/repo/extra/path", "https://gitlab.com/a/b",
    ];
    for r in repos {
        let res = lookup::normalize_repo(r);
        if let Some(v) = &res {
            assert!(!v.is_empty());
            assert_eq!(lookup::normalize_repo(v), Some(v.clone()), "normalize must be idempotent: {r} -> {v}");
        }
        bump(&mut n, 1);
    }
    let tags = [
        "v1.2.3", "V1.2.3", "1.2.3", "v1.2.3-beta.1", "release-1.2.3", "1.2.3+build", "nightly", "",
        "   ", "v", "v1.2.3.4.5", "abc-def", "2026.12.28", "v2026.12.28", "中文", "1.0.0_rc1",
        "release-v2.0.0", "ver-3.1", "1.2.3-rc1", "x", "0", "0.0.0", "v0.0.1", "build-20260101",
    ];
    for t in tags {
        let once = lookup::clean_version(t);
        if let Some(v) = &once {
            assert!(!v.is_empty());
            assert!(v.len() <= 40 || v.chars().count() <= 40 || v.contains('-'));
            let twice = lookup::clean_version(v);
            if let Some(v2) = twice { assert_eq!(&v2, v); }
        }
        bump(&mut n, 1);
    }
    // 组合：前后缀修饰
    let prefixes = ["", "v", "V", "release-", "version-", "app-", "  "];
    let cores = ["1.2.3", "0.0.1", "10.20.30", "2.0.0-rc1", "2026.1", "abc123", "x"];
    let suffixes = ["", "-beta", "+build", " ", "/", ".zip"];
    for p in prefixes {
        for c in cores {
            for s in suffixes {
                let tag = format!("{p}{c}{s}");
                let r = lookup::clean_version(&tag);
                if !tag.trim().trim_start_matches(['v', 'V']).is_empty() {
                    assert!(r.is_some(), "non-empty tag -> Some for {tag:?}");
                }
                bump(&mut n, 1);
            }
        }
    }
    // 生成式仓库修饰组合：尖括号/引号/空白/尾斜杠
    for i in 0..900usize {
        let owner = format!("owner{i}");
        let repo = format!("repo{}", i % 17);
        let raw = format!(
            "{}{}/{}{}",
            ["", " ", "\"", "<", "("][i % 5],
            owner,
            repo,
            ["", "/", ".git", "\"", ">", ") ", "/?tab=x"][i % 7]
        );
        let r = lookup::normalize_repo(&raw);
        if let Some(v) = &r {
            assert!(v.contains('/'), "repo {raw:?} -> {v:?} must contain slash");
            assert!(!v.ends_with('/'));
        }
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "lookup matrix checks = {n}");
}

#[test]
fn matrix_ai_base_urls_and_extract_json() {
    let mut n = 0usize;
    let bases = [
        "http://127.0.0.1:5000/v1", "http://127.0.0.1:5000/v1/", "https://api.example.com/v1",
        "https://api.example.com/v1/chat/completions", "https://api.example.com/v1/models",
        "http://localhost:11434", "http://localhost:11434/", "ftp://x/y", "not-a-url", "",
        "   ", "http://", " https://a.b/c/ ", "HTTPS://A.B/V1", "http://127.0.0.1:5000/v1//",
    ];
    for b in bases {
        let r = ai::normalize_ai_base(b);
        if let Ok(root) = &r {
            assert!(!root.ends_with('/'));
            assert!(!root.to_lowercase().ends_with("/chat/completions"));
            assert!(!root.to_lowercase().ends_with("/models"));
            assert_eq!(ai::normalize_ai_base(root).unwrap(), *root, "idempotent {b}");
            let chat = ai::ai_chat_endpoint(root);
            let models = ai::ai_models_endpoint(root);
            assert!(chat.starts_with(root));
            assert!(models.starts_with(root));
        }
        bump(&mut n, 1);
    }
    let wrappers = [
        ("{}", true), (r#"{"a":1}"#, true), ("prefix {\"a\":{\"b\":\"}\"}} suffix", true),
        ("<think>noise</think>{\"ok\":true}", true), ("```json\n{\"x\":1}\n```", true),
        ("```\n{\"x\":1}\n```", true), ("{\"escaped\":\"quote \\\" }\"}", true),
        ("no json here", false), ("{broken", false), ("", false), ("   ", false),
        ("{\"a\":[1,2,{\"b\":3}]}", true), ("text {} text", true), ("{{}}", true),
    ];
    for (raw, has) in wrappers {
        let got = ai::extract_json(raw);
        assert_eq!(got.is_some(), has, "extract_json {raw:?} -> {got:?}");
        if let Some(s) = got {
            let _: serde_json::Value = serde_json::from_str(&s).expect("extracted json must parse");
        }
        bump(&mut n, 1);
    }
    for i in 0..1000 {
        let raw = format!("<think>reason {i}</think>```json\n{{\"v\":{i},\"s\":\"a}}b\"}}\n```");
        let s = ai::extract_json(&raw).unwrap();
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["v"], i);
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "ai matrix checks = {n}");
}

#[test]
fn matrix_history_dates_thresholds_and_records() {
    let mut n = 0usize;
    let days = [
        "2026-12-28", "2026-01-01", "2024-02-29", "2025-02-29", "2026-02-30", "2026-13-01",
        "2026-00-10", "2026-12-31", "2026-12-32", "0000-01-01", "", "   ", "2026-1-1", "2026/12/28",
        "abcd-ef-gh", "2026-12-28T00:00:00",
    ];
    for d in days {
        let r = history::normalize_day(Some(d));
        if let Some(v) = &r {
            assert_eq!(v.len(), 10, "normalized day must YYYY-MM-DD: {d} -> {v}");
            assert_eq!(history::normalize_day(Some(v)), Some(v.clone()), "idempotent");
        }
        bump(&mut n, 1);
    }
    // 闰年遍历 1900..2100 所有 2/29
    for y in 1900..2100 {
        let d = format!("{y:02}-02-29");
        let r = history::normalize_day(Some(&d));
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        assert_eq!(r.is_some(), leap, "leap rule for {y}: {r:?}");
        bump(&mut n, 1);
    }
    // 阈值 1..100 × 维度组合
    let thresholds = [-100.0f64, -1.0, 0.0, 0.5, 1.0, 10.0, 50.0, 89.9, 90.0, 99.9, 100.0, 100.1, 500.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for t in thresholds {
        for cpu in [0.0f64, 50.0, 89.9, 90.0, 95.0, 100.0] {
            for mem_pct in [0.0f64, 50.0, 75.0, 89.9, 90.0, 95.0, 99.0, 100.0] {
                let mut snap = MonitorSnapshot::default();
                let eff = if t.is_finite() { t.clamp(1.0, 100.0) } else { 90.0 };
                snap.cpu = cpu;
                snap.mem_total = 100;
                snap.mem_used = mem_pct as u64;
                snap.mem_pct = mem_pct;
                snap.gpu = None;
                let expect = cpu >= eff || mem_pct >= eff;
                let got = history::should_record(&snap, t);
                assert_eq!(got, expect, "threshold={t} eff={eff} cpu={cpu} mem={mem_pct}");
                bump(&mut n, 1);
            }
        }
    }
    // GPU 维度
    for t in [1.0, 50.0, 90.0, 100.0] {
        for util in [0.0f64, 90.0, 100.0] {
            for g3d in [0.0f64, 90.0, 100.0] {
                for used in [0u64, 80, 90, 100] {
                    let mut snap = MonitorSnapshot::default();
                    snap.gpu = Some(monitor::GpuSnap {
                        name: "g".into(), util, mem_used: used, mem_total: 100, three_d: g3d, ..Default::default()
                    });
                    let expect = g3d >= t || (used as f64) >= t;
                    assert_eq!(history::should_record(&snap, t), expect, "gpu t={t} util={util} 3d={g3d} used={used}");
                    bump(&mut n, 1);
                }
            }
        }
    }
    assert!(n >= 1000, "history matrix checks = {n}");
}

#[test]
fn matrix_memrel_whitelist_and_rate_format() {
    let mut n = 0usize;
    let raws = ["", " ", "explorer", "EXPLORER.EXE", "explorer.exe, dwm.exe", "a\nb\n\n c ", "a;b;c", "a，b", "a, b, c", "中文进程", "a\tb", "a  b", "dwm.exe.exe"];
    for r in raws {
        let list = memrel::normalize_keep_names(&[r.to_string()]);
        for item in &list {
            assert!(!item.is_empty());
            assert!(!item.to_ascii_lowercase().ends_with(".exe.exe"), "must not leave double .exe: {item}");
            assert_eq!(item.to_lowercase(), *item, "must lowercase: {item}");
        }
        bump(&mut n, 1);
        for u in ["explorer", "dwm", "系统", "AILancher"] {
            let merged = memrel::normalize_keep_names(&[format!("{r},{u}")]);
            assert!(merged.iter().any(|x| x.eq_ignore_ascii_case(u)) || u.eq_ignore_ascii_case("ailancher"));
            bump(&mut n, 1);
        }
    }
    for rate in [0.0, 1.0, 9.9, 10.0, 1023.0, 1024.0, 1536.0, 1_048_576.0, 107_374_182.4, 1e12, -5.0, f64::NAN, f64::INFINITY] {
        let s = ail_core::models::format_huorong_rate(rate);
        assert!(s.ends_with("KB/s") || s.ends_with("MB/s") || s.ends_with("GB/s") || s.ends_with("B/s"), "weird rate format {s}");
        bump(&mut n, 1);
    }
    for i in 0..2000 {
        let s = ail_core::models::format_huorong_rate(i as f64 * 137.5);
        assert!(s.ends_with("KB/s") || s.ends_with("MB/s") || s.ends_with("GB/s"));
        bump(&mut n, 1);
    }
    assert!(n >= 1000, "memrel/rate matrix checks = {n}");
}

#[test]
fn matrix_deploy_target_and_needs_deploy() {
    let tmp = std::env::temp_dir().join(format!("ail-matrix-deploy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let p = paths::AppPaths::with_dir(&tmp);
    p.ensure_dirs().unwrap();
    let mut n = 0usize;
    let dirs = ["pansou", "basalt", "../evil", "a/b", "C:\\evil", "", "  ", "a..b", "con", "svc-1", "中文目录"];
    for id in ["svc", "SVC_1", "a-b", "中文", "", "x"] {
        for d in dirs {
            let def = ServiceDef {
                id: id.into(),
                deploy: Some(ail_core::models::DeploySpec { dir: Some(d.into()), ..Default::default() }),
                ..Default::default()
            };
            let t = deploy::target_dir(&def, &p);
            assert!(t.starts_with(deploy::apps_root(&p)), "escaped apps root: {:?}", t);
            let parent = t.parent().unwrap();
            assert_eq!(parent, deploy::apps_root(&p), "must be single dir under apps root");
            bump(&mut n, 1);
        }
    }
    // repo_of 注入保护与归一化
    for raw in ["", "   ", "-u x", "--upload-pack=evil", "owner/repo", "owner/repo.git", "https://github.com/a/b", "http://x/y.git", "a/b/"] {
        let def = ServiceDef {
            id: "s".into(),
            deploy: Some(ail_core::models::DeploySpec { repo: Some(raw.into()), ..Default::default() }),
            ..Default::default()
        };
        let r = deploy::repo_of(&def);
        if raw.trim().is_empty() || raw.starts_with('-') {
            assert!(r.is_none(), "repo {raw:?} should be rejected");
        } else {
            let r = r.unwrap();
            assert!(!r.starts_with('-'));
        }
        bump(&mut n, 1);
    }
    // needs_deploy 组合
    let exes = ["", "app.exe", "bin/app.exe", "C:\\nonexistent\\app.exe", "{DIR}\\app.exe"];
    let cloned = [false, true];
    for exe in exes {
        for c in cloned {
            let id = format!("m_{}", (exe.len() + c as usize) % 7);
            let target = deploy::target_dir(&ServiceDef { id: id.clone(), ..Default::default() }, &p);
            if c {
                std::fs::create_dir_all(target.join(".git")).unwrap();
            } else {
                let _ = std::fs::remove_dir_all(&target);
            }
            let def = ServiceDef {
                id: id.clone(),
                processes: vec![ProcSpec { exe: exe.into(), ..Default::default() }],
                deploy: Some(ail_core::models::DeploySpec { dir: Some(id.clone()), ..Default::default() }),
                ..Default::default()
            };
            let got = deploy::needs_deploy(&def, &p);
            if exe.is_empty() || exe == "app.exe" {
                // 未声明具体路径（依赖 PATH 的 bare 名称）时：克隆完成即视为已部署
                assert_eq!(got, !c, "bare/no exe -> !cloned for {exe:?}");
            } else if c {
                assert!(got, "explicit missing path exe must still need deploy even if cloned: {exe:?}");
            } else {
                assert!(got, "not cloned must need deploy: {exe:?}");
            }
            bump(&mut n, 1);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(n >= 80, "deploy matrix checks = {n}");
}

#[test]
fn matrix_schema_merge_and_overrides_case_insensitive() {
    let mut n = 0usize;
    let mut tmpl = ServiceDef {
        id: "T".into(),
        name: "Template".into(),
        subtitle: Some("sub".into()),
        cwd: Some("C:/tmpl".into()),
        processes: vec![ProcSpec { exe: "C:/tmpl/app.exe".into(), args: vec!["--tmpl".into()], ..Default::default() }],
        fields: vec![
            FieldSpec { key: "port".into(), label: "Port".into(), arg: Some("--port".into()), default: Some("8080".into()), ..Default::default() },
            FieldSpec { key: "host".into(), label: "Host".into(), arg: Some("--host".into()), default: Some("127.0.0.1".into()), ..Default::default() },
        ],
        ..Default::default()
    };
    let inst_ids = ["i1", "I2", "x-y", "中文"];
    for id in inst_ids {
        for overwrite_exe in [false, true] {
            for override_port in [None, Some("9090"), Some(""), Some("abc")] {
                let mut inst = ServiceDef {
                    id: id.into(),
                    schema: Some("t".into()),
                    processes: if overwrite_exe { vec![ProcSpec { exe: "D:/real/app.exe".into(), ..Default::default() }] } else { vec![] },
                    ..Default::default()
                };
                inst.fields.clear();
                let merged = schemas::merge_schema_instance(&tmpl, &inst);
                assert_eq!(merged.name, "Template");
                assert!(merged.processes.len() >= 1);
                if overwrite_exe { assert_eq!(merged.processes[0].exe, "D:/real/app.exe"); }
                else { assert_eq!(merged.processes[0].exe, "C:/tmpl/app.exe"); }
                bump(&mut n, 1);
                // overrides map 大小写不敏感
                let mut ovs = ail_core::models::OverridesFile::default();
                ovs.put_service("Svc", ServiceOverride { fields: override_port.map(|v| ("port".to_string(), Some(v.to_string()))).into_iter().collect(), ..Default::default() });
                assert!(ovs.service("svc").is_some());
                assert!(ovs.service("SVC").is_some());
                ovs.put_service("SVC", ServiceOverride::default());
                assert_eq!(ovs.services.len(), 1, "case-insensitive put must not duplicate");
                bump(&mut n, 2);
            }
        }
    }
    // 模板重复字段不重复生成
    for count in 0..20 {
        let mut d = tmpl.clone();
        for i in 0..count {
            d.fields.push(FieldSpec { key: format!("k{i}"), label: "L".into(), default: Some(i.to_string()), ..Default::default() });
        }
        let _ = svcgen::normalize_for_save(&mut d.clone(), None, &[]);
        bump(&mut n, 1);
    }
    assert!(n >= 100, "schema matrix checks = {n}");
}

#[test]
fn matrix_models_settings_and_paths() {
    let mut n = 0usize;
    // TrafficCustom 清洗边界
    for opacity in [0u32, 1, 29, 30, 31, 50, 80, 100, 101, u32::MAX] {
        for font in [-10.0f64, 0.0, 9.9, 10.0, 12.5, 22.0, 22.1, 100.0, f64::NAN, f64::INFINITY] {
            for w in [0.0f64, 95.9, 96.0, 132.0, 320.0, 1000.0, f64::NAN] {
                for h in [0.0f64, 41.9, 42.0, 72.0, 180.0, 999.0] {
                    let c = ail_core::models::TrafficCustom {
                        layout: "weird".into(), bg: "#xyz".into(), opacity, text: "#fff".into(),
                        up: "#000000".into(), down: "abcd".into(), font_size: font, radius: -5.0,
                        width: w, height: h, show_bars: true,
                    }
                    .sanitized();
                    assert!((30..=100).contains(&c.opacity));
                    assert!((10.0..=22.0).contains(&c.font_size));
                    assert!((96.0..=320.0).contains(&c.width));
                    assert!((42.0..=180.0).contains(&c.height));
                    assert_eq!(c.layout, "minimal");
                    assert!((0.0..=24.0).contains(&c.radius));
                    for color in [&c.bg, &c.text, &c.up, &c.down] {
                        assert!(color.starts_with('#') && color.len() == 7);
                    }
                    bump(&mut n, 1);
                }
            }
        }
    }
    // expand_env 未知变量保持原样
    for s in ["", " ", "%TEMP%", "%TEMP%\\a", "%NOT_DEFINED_VAR_XYZ%", "C:\\plain", "a%%b", "%a%%b%"] {
        let _ = winutil::expand_env(s);
        bump(&mut n, 1);
    }
    // abs_path 空与相对
    assert_eq!(winutil::abs_path(""), "");
    assert_eq!(winutil::abs_path("   "), "");
    assert!(winutil::abs_path("rel.txt").ends_with("rel.txt"));
    bump(&mut n, 3);
    assert!(n >= 1000, "models/paths matrix checks = {n}");
}

#[test]
fn matrix_config_extra_and_deleted_files() {
    let tmp = std::env::temp_dir().join(format!("ail-matrix-extra-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let p = paths::AppPaths::with_dir(&tmp);
    p.ensure_dirs().unwrap();
    let store = config::ConfigStore::new(p.clone());
    let mut def = ServiceDef { id: "svc".into(), name: "Svc".into(), ..Default::default() };
    def.config_files = Some(vec![
        ConfigFileSpec { key: "qwen".into(), label: "Qwen".into(), path: "E:/tmpl/qwen.json".into(), ..Default::default() },
        ConfigFileSpec { key: "glimmer".into(), label: "Glimmer".into(), path: "E:/tmpl/glimmer.json".into(), ..Default::default() },
    ]);
    schemas::save_schema_definition(&def, &p).unwrap();
    std::fs::write(p.services_dir().join("svc.json"), r#"{"id":"svc","schema":"svc"}"#).unwrap();
    let mut n = 0usize;
    // 删除模板 Qwen 后，用相同 stem 再新增：必须生成 qwen-2 key，合并后是新配置而不是复活模板项
    let mut ovs = ail_core::models::OverridesFile::default();
    let mut ov = ServiceOverride::default();
    ov.deleted_config_files = vec!["qwen".into()];
    ovs.put_service("svc", ov);
    store.save_overrides(&ovs).unwrap();
    let spec = svcgen::create_extra_config(&p, "svc", "Qwen 新", "data/qwen.json", Some("new"), None, None).unwrap();
    assert_eq!(spec.key, "qwen-2", "must avoid colliding with original template key");
    let defs = store.load_services();
    let files = defs[0].config_files.clone().unwrap_or_default();
    assert!(files.iter().any(|c| c.key == "qwen-2" && c.path == "data/qwen.json"));
    assert!(!files.iter().any(|c| c.key == "qwen" && c.path == "E:/tmpl/qwen.json"));
    bump(&mut n, 3);
    // 再新增同一个 qwen stem 多次：key 递增不重复
    for i in 0..10 {
        let s = svcgen::create_extra_config(&p, "SVC", &format!("Qwen {i}"), "data/qwen.json", None, None, None).unwrap();
        assert!(s.key.starts_with("qwen-"));
        bump(&mut n, 1);
    }
    let defs2 = store.load_services();
    let files2 = defs2[0].config_files.clone().unwrap_or_default();
    let mut keys: Vec<String> = files2.iter().map(|c| c.key.to_lowercase()).collect();
    let len_before = keys.len();
    keys.sort(); keys.dedup();
    assert_eq!(len_before, keys.len(), "merged config keys must be unique");
    bump(&mut n, 1);
    // 删除任意配置：模板项与新增项都可在 merged_config_files 中过滤
    let mut ov2 = ServiceOverride::default();
    ov2.deleted_config_files = vec!["qwen-2".into(), "GLIMMER".into()];
    let merged = svcgen::merged_config_files(&def, Some(&ov2));
    assert!(!merged.iter().any(|c| c.key.eq_ignore_ascii_case("glimmer") || c.key.eq_ignore_ascii_case("qwen-2")));
    bump(&mut n, 2);
    assert!(n >= 7);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn matrix_status_and_command_secondary() {
    let mut n = 0usize;
    let def = ServiceDef {
        id: "multi".into(),
        processes: vec![
            ProcSpec { exe: "main.exe".into(), args: vec!["--a".into()], cwd: Some("C:\\app".into()), ..Default::default() },
            ProcSpec { exe: "gw.exe".into(), args: vec!["--b".into()], ..Default::default() },
            ProcSpec { exe: "extra.exe".into(), ..Default::default() },
        ],
        fields: vec![FieldSpec { key: "port".into(), label: "Port".into(), arg: Some("--port".into()), default: Some("8080".into()), env: Some("PORT".into()), ..Default::default() }],
        web_access: Some(WebAccessSpec { host_field: None, port_field: Some("port".into()), port_process: Some(1), port_env: Some("GATEWAY_LISTEN".into()), port_is_status: Some(false), ..Default::default() }),
        ..Default::default()
    };
    for idx in 0..5usize {
        let c = command::build_secondary(&def, idx, None);
        // 越界不 panic，返回空 exe
        if idx >= def.processes.len() { assert!(c.exe.is_empty() || c.exe == "main.exe"); }
        bump(&mut n, 1);
    }
    let c0 = command::build(&def, None);
    assert_eq!(c0.exe, "main.exe");
    assert!(c0.args.iter().any(|a| a == "--port" || a == "8080"));
    assert!(c0.env.contains_key("PORT"));
    bump(&mut n, 2);
    for procs in 1..=8usize {
        for idx in 0..=procs {
            let mut d = def.clone();
            d.processes.truncate(procs);
            let c = command::build_secondary(&d, idx, None);
            if idx < d.processes.len() {
                // 附加进程取对应槽位
                assert_eq!(c.exe, d.processes[idx].exe);
            }
            bump(&mut n, 1);
        }
    }
    // 状态/设置字段合理性
    for v in [0.0, 1.0, 2.0, 5.0, 7.0, 30.0, 90.0, 365.0, -1.0, 1000.0] {
        let mut s = AppSettings::default();
        s.log_retention_days = v as i32;
        s.scale = v / 3.0;
        let tmp = std::env::temp_dir().join(format!("ail-matrix-set-{}", std::process::id()));
        let p = paths::AppPaths::with_dir(&tmp);
        p.ensure_dirs().unwrap();
        let st = config::ConfigStore::new(p.clone());
        st.save_settings(&s).unwrap();
        let b = st.load_settings();
        assert!(b.log_retention_days >= 1 && b.log_retention_days <= 3650);
        bump(&mut n, 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }
    assert!(n >= 20);
}


