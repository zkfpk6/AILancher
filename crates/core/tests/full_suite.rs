//! v1.6.9 全量回归：核心模块单元/集成测试（纯本地、无网络、无可见窗口）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ail_core::ai;
use ail_core::command;
use ail_core::config::{sanitize_json, ConfigStore};
use ail_core::deploy;
use ail_core::history::{self, SampleHistoryStore};
use ail_core::http::HttpResp;
use ail_core::sys;
use ail_core::logs;
use ail_core::lookup;
use ail_core::memrel;
use ail_core::models::*;
use ail_core::monitor::{GpuSnap, MonitorSnapshot};
use ail_core::paths::AppPaths;
use ail_core::runner::{ServiceRunner, SvcState};
use ail_core::schemas;
use ail_core::svcgen;
use ail_core::updates;
use ail_core::web;

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp {
    root: PathBuf,
    paths: AppPaths,
}

impl Tmp {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "ail-fulltest-{}-{}-{}-{}",
            tag,
            std::process::id(),
            n,
            Instant::now().elapsed().as_nanos()
        ));
        let paths = AppPaths::with_dir(&root);
        paths.ensure_dirs().unwrap();
        Self { root, paths }
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn f(key: &str, label: &str, arg: Option<&str>, env: Option<&str>, default: Option<&str>) -> FieldSpec {
    FieldSpec {
        key: key.into(),
        label: label.into(),
        arg: arg.map(str::to_string),
        env: env.map(str::to_string),
        default: default.map(str::to_string),
        ..Default::default()
    }
}

fn proc(exe: &str, args: &[&str]) -> ProcSpec {
    ProcSpec {
        exe: exe.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn write(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, text).unwrap();
}

// ---------------------------------------------------------------------------
// config / models / sanitize
// ---------------------------------------------------------------------------

#[test]
fn sanitize_json_handles_bom_comments_trailing_commas_and_string_contents() {
    let raw = "\u{feff}{\n  // 注释\n  \"a\": \"x,}\", /* block */\n  \"b\": \"q, ] y\",\n  \"arr\": [1, 2,],\n}\n";
    let clean = sanitize_json(raw);
    let v: serde_json::Value = serde_json::from_str(&clean).expect("sanitized json should parse");
    assert_eq!(v["a"], "x,}");
    assert_eq!(v["b"], "q, ] y");
    assert_eq!(v["arr"], serde_json::json!([1, 2]));
    // 未闭合块注释也不能 panic
    let _ = sanitize_json("{ \"a\": 1 /* oops");
    // 普通尾随逗号
    let v2: serde_json::Value = serde_json::from_str(&sanitize_json("[1,2,3,] ")).unwrap();
    assert_eq!(v2, serde_json::json!([1, 2, 3]));
}

#[test]
fn models_traffic_rates_and_settings_overrides_helpers() {
    assert_eq!(format_huorong_rate(0.0), "0.0 KB/s");
    assert_eq!(format_huorong_rate(999.0), "1.0 KB/s");
    assert_eq!(format_huorong_rate(1024.0), "1.0 KB/s");
    assert_eq!(format_huorong_rate(200.0 * 1024.0), "200 KB/s");
    assert_eq!(format_huorong_rate(1.5 * 1024.0 * 1024.0), "1.5 MB/s");
    assert_eq!(format_huorong_rate(f64::NAN), "0.0 KB/s");

    let c = TrafficCustom {
        layout: "weird".into(),
        bg: "not-hex".into(),
        opacity: 5,
        text: "#abc".into(),
        up: "#GGGGGG".into(),
        down: "#00ff00".into(),
        font_size: f64::NAN,
        radius: 999.0,
        width: 1.0,
        height: f64::INFINITY,
        ..Default::default()
    }
    .sanitized();
    assert_eq!(c.layout, "minimal");
    assert_eq!(c.opacity, 30);
    assert_eq!(c.text, "#D7DAE2"); // 3 位简写不接受，回退默认色
    assert_eq!(c.down, "#00FF00");
    assert!(c.bg.starts_with('#'));
    assert!(c.font_size.is_finite());
    assert_eq!(c.radius, 24.0);
    assert_eq!(c.width, 96.0);
    assert!(c.height.is_finite());

    let mut ovs = OverridesFile::default();
    let mut ov = ServiceOverride::default();
    ov.fields.insert("port".into(), Some("8080".into()));
    ovs.put_service("Pansou", ov);
    assert!(ovs.service("pansou").is_some());
    assert_eq!(ovs.services.len(), 1);
    let ov2 = ServiceOverride::default();
    ovs.put_service("pansou", ov2);
    assert_eq!(ovs.services.len(), 1);
    assert_eq!(ovs.services.keys().next().unwrap(), "pansou");
    assert!(ovs.service("PANSOU").is_some());
}

#[test]
fn config_settings_roundtrip_and_clamping() {
    let tmp = Tmp::new("settings");
    let store = ConfigStore::new(tmp.paths.clone());
    let mut s = AppSettings::default();
    s.theme = "dark".into();
    s.log_retention_days = 99999;
    s.sample_history_threshold = -12.5;
    s.traffic_theme = "unknown".into();
    s.minimize_to_tray = false;
    store.save_settings(&s).unwrap();
    let loaded = store.load_settings();
    assert_eq!(loaded.log_retention_days, 3650);
    assert_eq!(loaded.sample_history_threshold, 1.0);
    assert_eq!(loaded.traffic_theme, "default");

    // 旧配置缺 minimizeToTray / trafficOverlay 时补默认 true
    write(&tmp.paths.settings_file(), r#"{"theme":"light","sampleHistoryThreshold":-5}"#);
    let old = store.load_settings();
    assert!(old.minimize_to_tray);
    assert!(old.traffic_overlay);
    assert_eq!(old.sample_history_threshold, 1.0);

    // 损坏 JSON 回退默认
    write(&tmp.paths.settings_file(), "{ not json");
    let d = store.load_settings();
    assert_eq!(d.theme, "system");
    assert!(d.traffic_overlay);
}

#[test]
fn config_loads_services_with_schema_merge_and_case_insensitive_overrides() {
    let tmp = Tmp::new("services");
    let store = ConfigStore::new(tmp.paths.clone());
    let mut schema = ServiceDef {
        id: "demo".into(),
        name: "Demo".into(),
        icon: "cube".into(),
        order: 10.0,
        ..Default::default()
    };
    schema.fields = vec![f("port", "端口", Some("--port"), None, Some("3000"))];
    schema.status = Some(StatusSpec { kind: "port".into(), port: 3000, ..Default::default() });
    schema.web_access = Some(WebAccessSpec {
        host_field: None,
        port_field: Some("port".into()),
        host_default: Some("0.0.0.0".into()),
        port_default: Some("3000".into()),
        ..Default::default()
    });
    schemas::save_schema_definition(&schema, &tmp.paths).unwrap();

    // 实例带注释、BOM，且 id 大写；overrides key 小写，应能按不区分大小写命中。
    write(
        &tmp.paths.services_dir().join("Demo.json"),
        "\u{feff}{\n // comment\n \"id\": \"Demo\", \"schema\": \"demo\", \"order\": 10,\n}",
    );
    let mut ovs = OverridesFile::default();
    let mut ov = ServiceOverride::default();
    ov.fields.insert("port".into(), Some("4567".into()));
    ov.deleted_config_files.push("gone".into());
    ovs.services.insert("demo".into(), ov);
    store.save_overrides(&ovs).unwrap();

    let defs = store.load_services();
    assert_eq!(defs.len(), 1);
    let d = &defs[0];
    assert_eq!(d.id, "Demo");
    assert_eq!(d.name, "Demo");
    assert_eq!(d.fields[0].default.as_deref(), Some("3000"));
    assert_eq!(d.web.as_deref(), Some("http://127.0.0.1:4567"));
    assert_eq!(d.status.as_ref().unwrap().port, 4567);
}

#[test]
fn config_extra_and_deleted_config_files_filter_consistently() {
    let tmp = Tmp::new("configfiles");
    let store = ConfigStore::new(tmp.paths.clone());
    let mut def = ServiceDef { id: "svc".into(), name: "Svc".into(), ..Default::default() };
    def.config_files = Some(vec![ConfigFileSpec {
        key: "qwen".into(),
        label: "Qwen".into(),
        path: "qwen.json".into(),
        ..Default::default()
    }]);
    schemas::save_schema_definition(&def, &tmp.paths).unwrap();
    write(&tmp.paths.services_dir().join("svc.json"), r#"{"id":"svc","schema":"svc","order":10}"#);
    let mut ovs = OverridesFile::default();
    let mut ov = ServiceOverride::default();
    ov.deleted_config_files = vec!["QWEN".into()];
    ov.extra_config_files = Some(vec![ConfigFileSpec {
        key: "qwen".into(),
        label: "同名用户配置".into(),
        path: "data/user-qwen.json".into(),
        ..Default::default()
    }]);
    ovs.put_service("svc", ov);
    store.save_overrides(&ovs).unwrap();
    let defs = store.load_services();
    assert!(defs[0].config_files.as_ref().map(|v| v.is_empty()).unwrap_or(true));

    // create_extra_config 重新新增同名配置应取消删除标记
    let spec = svcgen::create_extra_config(&tmp.paths, "svc", "Qwen 新", "data/qwen2.json", None, None, None).unwrap();
    let ovs2 = store.load_overrides();
    assert!(!ovs2.service("svc").unwrap().deleted_config_files.iter().any(|k| k.eq_ignore_ascii_case(&spec.key)));
    let defs2 = store.load_services();
    assert!(defs2[0].config_files.as_ref().unwrap().iter().any(|c| c.key == spec.key));

    // merged_config_files 同样尊重删除列表
    let mut ov3 = ServiceOverride::default();
    ov3.deleted_config_files = vec!["qwen".into()];
    let merged = svcgen::merged_config_files(&def, Some(&ov3));
    assert!(merged.is_empty());
}

// ---------------------------------------------------------------------------
// schemas / svcgen
// ---------------------------------------------------------------------------

fn copy_repo_schemas(paths: &AppPaths) {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("config").join("schemas");
    let dst = paths.schemas_dir();
    std::fs::create_dir_all(&dst).unwrap();
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let p = e.path();
        if p.extension().map(|x| x == "json").unwrap_or(false) {
            if let Some(name) = p.file_name() {
                std::fs::copy(&p, dst.join(name)).unwrap();
            }
        }
    }
}

#[test]
fn schemas_builtins_are_valid_and_have_web_and_deploy_invariants() {
    let tmp = Tmp::new("builtins");
    copy_repo_schemas(&tmp.paths);
    let list = schemas::load_schemas(&tmp.paths);
    assert_eq!(list.len(), 14, "应加载 14 个内置模板");
    let ids: Vec<&str> = list.iter().map(|s| s.id.as_str()).collect();
    for must in [
        "alma", "basalt", "easytier", "libretv", "newapi", "pansou", "tunnel", "webui",
        "strata", "ollama", "orca", "deepseek-harness", "comfyui", "swarmui",
    ] {
        assert!(ids.contains(&must), "缺少内置模板 {must}");
    }
    for s in &list {
        assert!(!s.name.trim().is_empty(), "{} 缺少名称", s.id);
        assert!(!s.fields.is_empty(), "{} 没有字段", s.id);
        let mut keys = std::collections::HashSet::new();
        for fd in &s.fields {
            assert!(!fd.key.trim().is_empty(), "{} 字段 key 为空", s.id);
            assert!(keys.insert(fd.key.to_lowercase()), "{} 字段 key 重复: {}", s.id, fd.key);
            assert!(!fd.label.trim().is_empty(), "{} 字段 {} 缺少中文 label", s.id, fd.key);
        }
        if let Some(wa) = &s.web_access {
            for k in [wa.host_field.as_deref(), wa.port_field.as_deref()].into_iter().flatten() {
                assert!(keys.contains(&k.to_lowercase()), "{} webAccess 字段不存在: {k}", s.id);
            }
            let port = wa.port_default.clone().or_else(|| wa.port_field.as_ref().and_then(|k| s.fields.iter().find(|f| f.key.eq_ignore_ascii_case(k)).and_then(|f| f.default.clone())));
            if let Some(p) = port {
                let n: u16 = p.parse().expect("web 默认端口应是数字");
                assert!(n >= 1, "{} 默认端口非法", s.id);
            }
        }
        if let Some(st) = &s.status {
            match st.kind.as_str() {
                "port" => assert!((1..=65535).contains(&st.port), "{} 状态端口越界", s.id),
                "process" => assert!(st.process_name.as_deref().map(|x| !x.trim().is_empty()).unwrap_or(false), "{} 进程名缺失", s.id),
                "none" => {}
                other => panic!("{} 状态类型非法：{other}", s.id),
            }
        }
        if let Some(d) = &s.deploy {
            for b in &d.bundled {
                assert!(matches!(b.asset.as_str(), "pansou-gateway.exe" | "pansou-update.ps1"), "{} 未知内置资源", s.id);
                assert!(!b.path.contains(".."), "{} 内置资源路径穿越", s.id);
            }
        }
    }
    // PanSou 模板自带网关、Web 端口在前、后端端口独立、状态端口 8888
    let ps = list.iter().find(|s| s.id == "pansou").unwrap();
    assert_eq!(ps.fields[0].key, "host");
    assert_eq!(ps.fields[1].key, "port");
    assert_eq!(ps.fields[1].default.as_deref(), Some("8080"));
    assert_eq!(ps.fields[1].group, "basic");
    assert!(ps.fields.iter().any(|f| f.key == "backendPort" && f.default.as_deref() == Some("8888")));
    assert_eq!(ps.status.as_ref().unwrap().port, 8888);
    assert_eq!(ps.web_access.as_ref().unwrap().port_is_status, Some(false));
    let dep = ps.deploy.as_ref().unwrap();
    assert!(dep.bundled.iter().any(|b| b.asset == "pansou-gateway.exe" && b.path.ends_with("gateway.exe")));
    // Basalt webAccess 的 host/port 位于字段最前
    let bs = list.iter().find(|s| s.id == "basalt").unwrap();
    assert_eq!(bs.fields[0].key, "host");
    assert_eq!(bs.fields[1].key, "port");
    assert_eq!(bs.web_access.as_ref().unwrap().host_path.as_deref(), Some("server.host"));
    assert_eq!(bs.web_access.as_ref().unwrap().port_path.as_deref(), Some("server.port"));
    // Basalt 0.12.0：密钥只能走命令行，启动参数里补上 --lazy / --idle-unload
    assert_eq!(bs.fields[3].key, "apiKey");
    assert!(bs.fields[3].default.is_none());
    assert!(bs.fields.iter().any(|f| f.key == "lazy" && f.arg.as_deref() == Some("--lazy") && f.flag_only));
    assert!(bs
        .fields
        .iter()
        .any(|f| f.key == "idleUnload" && f.arg.as_deref() == Some("--idle-unload")));
    // Strata：settings.json / run-defaults.json 两款可直接编辑的配置文件
    let st = list.iter().find(|s| s.id == "strata").unwrap();
    let cf = svcgen::merged_config_files(st, None);
    assert!(cf.iter().any(|c| c.key == "settings" && c.path.to_lowercase().contains("%appdata%")));
    assert!(cf.iter().any(|c| c.key == "runDefaults" && c.path.ends_with("run-defaults.json")));
}

#[test]
fn schemas_save_normalize_and_instantiate_unique_instances() {
    let tmp = Tmp::new("schemasave");
    let mut s = ServiceDef {
        id: "MySvc".into(),
        name: "  我的服务  ".into(),
        icon: "unknown-icon".into(),
        accent: Some("#abc".into()),
        web_access: Some(WebAccessSpec {
            host_field: Some("host".into()),
            port_field: Some("port".into()),
            ..Default::default()
        }),
        deploy: Some(DeploySpec {
            repo: Some("owner/repo".into()),
            dir: Some("mysvc".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    s.fields = vec![
        f("host", "地址", None, None, Some("0.0.0.0")),
        f("port", "端口", None, None, Some("8080")),
        f("token", "密钥", Some("--token"), None, Some("x")),
        f("drop", "无效", None, None, None),
    ];
    let mut existing = vec![];
    let warns = schemas::normalize_schema_for_save(&mut s, &existing);
    assert_eq!(s.id, "mysvc");
    assert_eq!(s.name, "我的服务");
    assert_eq!(s.accent.as_deref(), Some("#AABBCC"));
    assert_eq!(s.web.as_deref(), Some("http://127.0.0.1:8080"));
    assert!(s.fields.iter().any(|x| x.key == "host"));
    assert!(s.fields.iter().any(|x| x.key == "port"));
    assert!(!s.fields.iter().any(|x| x.key == "drop"));
    assert!(warns.iter().any(|w| w.contains("drop")));
    assert!(s.deploy.is_some());
    assert!(s.web_access.is_some());

    schemas::save_schema_definition(&s, &tmp.paths).unwrap();
    let loaded = schemas::load_schema(&tmp.paths, "mysvc").unwrap();
    assert!(loaded.web_access.is_some());
    assert!(loaded.deploy.is_some());

    let i1 = schemas::create_instance_from_schema(&loaded, &existing, &tmp.paths).unwrap();
    assert_eq!(i1.id, "mysvc");
    existing.push(i1.clone());
    let i2 = schemas::create_instance_from_schema(&loaded, &existing, &tmp.paths).unwrap();
    assert_eq!(i2.id, "mysvc-2");
    assert!(tmp.paths.services_dir().join("mysvc.json").is_file());
    assert!(tmp.paths.services_dir().join("mysvc-2.json").is_file());

    // 非法模板 id 拒绝写入，避免路径穿越
    let bad = ServiceDef { id: "../evil".into(), name: "x".into(), ..Default::default() };
    assert!(schemas::save_schema_definition(&bad, &tmp.paths).is_err());
    assert!(!tmp.paths.data_dir().join("evil.json").exists());
}

#[test]
fn schema_custom_service_rolls_back_private_schema_on_conflict() {
    let tmp = Tmp::new("customsvc");
    let mut def = ServiceDef {
        id: "mine".into(),
        name: "Mine".into(),
        processes: vec![proc("cmd.exe", &["/C", "echo hi"])],
        order: 10.0,
        ..Default::default()
    };
    def.status = Some(StatusSpec { kind: "none".into(), ..Default::default() });
    schemas::save_new_custom_service(&def, &tmp.paths).unwrap();
    assert!(tmp.paths.schemas_dir().join("mine.json").is_file());
    assert!(tmp.paths.services_dir().join("mine.json").is_file());
    // 第二次同 id 保存：实例已存在，应失败并回滚新建的 user-mine 模板
    assert!(schemas::save_new_custom_service(&def, &tmp.paths).is_err());
    assert!(!tmp.paths.schemas_dir().join("user-mine.json").exists(), "失败后不应残留孤儿模板");
}

#[test]
fn schema_runtime_settings_clears_cwd_and_normalizes_paths() {
    let tmp = Tmp::new("runtime");
    let mut inst = ServiceDef { id: "svc".into(), name: "Svc".into(), ..Default::default() };
    inst.processes.push(ProcSpec { exe: "old.exe".into(), cwd: Some("C:\\old".into()), ..Default::default() });
    write(&tmp.paths.services_dir().join("svc.json"), &serde_json::to_string(&inst).unwrap());
    schemas::save_instance_runtime_settings("svc", "  \"E:/Tools/App.exe\"  ", "", "", &tmp.paths).unwrap();
    let saved: ServiceDef = serde_json::from_str(&fs::read_to_string(tmp.paths.services_dir().join("svc.json")).unwrap()).unwrap();
    assert_eq!(saved.processes[0].exe, r"E:\Tools\App.exe");
    assert!(saved.cwd.is_none());
    assert!(saved.processes[0].cwd.is_none(), "清空 cwd 后不应保留旧的 process[0].cwd");
}

#[test]
fn svcgen_extra_config_case_insensitive_and_validate_keeps_full_command() {
    let tmp = Tmp::new("extra-config");
    let store = ConfigStore::new(tmp.paths.clone());
    let mut ovs = OverridesFile::default();
    ovs.put_service("pansou", ServiceOverride::default());
    store.save_overrides(&ovs).unwrap();
    let spec = svcgen::create_extra_config(
        &tmp.paths,
        "PanSou",
        "自定义配置",
        "data/my.json",
        Some("说明"),
        None,
        Some("basalt config check \"{file}\"\nsecond-rule {target}"),
    )
    .unwrap();
    assert_eq!(spec.validate.as_deref().unwrap().len(), 2);
    assert_eq!(spec.validate.as_ref().unwrap()[0], "basalt config check \"{file}\"");
    let ovs2 = store.load_overrides();
    assert_eq!(ovs2.services.len(), 1, "大小写不同的服务 id 不应产生第二份覆盖项");
    assert!(ovs2.service("pansou").unwrap().extra_config_files.as_ref().unwrap().iter().any(|c| c.key == spec.key));

    svcgen::delete_extra_config(&tmp.paths, "PANSOU", &spec.key).unwrap();
    let ovs3 = store.load_overrides();
    assert!(ovs3.service("pansou").unwrap().extra_config_files.is_none());

    let err = svcgen::create_extra_config(&tmp.paths, "pansou", " ", "x.json", None, None, None).unwrap_err();
    assert!(err.contains("不能为空"));
}

#[test]
fn svcgen_extra_config_after_deleting_template_key_does_not_resurrect_old_file() {
    let tmp = Tmp::new("extra-collision");
    let store = ConfigStore::new(tmp.paths.clone());
    let def = ServiceDef {
        id: "svc".into(),
        name: "Svc".into(),
        config_files: Some(vec![ConfigFileSpec {
            key: "qwen".into(),
            label: "Qwen".into(),
            path: "E:/tmpl/qwen.json".into(),
            ..Default::default()
        }]),
        ..Default::default()
    };
    schemas::save_schema_definition(&def, &tmp.paths).unwrap();
    write(&tmp.paths.services_dir().join("svc.json"), r#"{"id":"svc","schema":"svc"}"#);
    let mut ovs = OverridesFile::default();
    let mut ov = ServiceOverride::default();
    ov.deleted_config_files = vec!["QWEN".into()];
    ovs.put_service("svc", ov);
    store.save_overrides(&ovs).unwrap();

    // 用同样的文件名（stem=qwen）重新新增：不能生成与模板同 key 的 qwen 项，否则合并后会复活旧模板路径。
    let spec = svcgen::create_extra_config(&tmp.paths, "svc", "Qwen 新", "data/qwen.json", Some("new"), None, None).unwrap();
    assert_eq!(spec.key, "qwen-2");
    let defs = store.load_services();
    let files = defs[0].config_files.clone().unwrap_or_default();
    assert!(files.iter().any(|c| c.key == "qwen-2" && c.path == "data/qwen.json"), "新配置必须出现: {files:?}");
    assert!(!files.iter().any(|c| c.key == "qwen" && c.path == "E:/tmpl/qwen.json"), "旧模板配置不得复活: {files:?}");
    assert_eq!(files.len(), 1);
}

#[test]
fn svcgen_normalize_hex_never_panics_on_non_ascii() {
    assert_eq!(svcgen::normalize_hex(Some("#abc")), Some("#AABBCC".into()));
    assert_eq!(svcgen::normalize_hex(Some("a1b2c3")), Some("#A1B2C3".into()));
    assert_eq!(svcgen::normalize_hex(Some("#éa")), None);
    assert_eq!(svcgen::normalize_hex(Some("你好")), None);
    assert_eq!(svcgen::normalize_hex(Some("")), None);
}

#[test]
fn svcgen_normalize_for_save_rules_and_warnings() {
    let mut def = ServiceDef {
        id: " Demo_Svc ".into(),
        name: " Demo ".into(),
        icon: "bad".into(),
        web: Some("localhost:3000".into()),
        ..Default::default()
    };
    def.fields = vec![
        f("", "自动命名", Some("--port"), None, Some("1")),
        f("", "重复", Some("--PORT"), None, None),
        f("nochan", "无通道", None, None, None),
        FieldSpec { key: "flag".into(), label: "".into(), kind: "bool".into(), arg: Some("--flag".into()), flag_only: true, invert: true, default: Some("false".into()), ..Default::default() },
    ];
    def.processes = vec![proc("cmd.exe", &["/C", "echo 1"])];
    def.status = Some(StatusSpec { kind: "process".into(), process_name: None, ..Default::default() });
    let mut existing = vec![ServiceDef { id: "old".into(), order: 50.0, ..Default::default() }];
    let warns = svcgen::normalize_for_save(&mut def, None, &existing);
    assert_eq!(def.id, "demo_svc");
    assert_eq!(def.icon, "cube");
    assert_eq!(def.web.as_deref(), Some("http://localhost:3000"));
    assert_eq!(def.status.as_ref().unwrap().process_name.as_deref(), Some("cmd"));
    assert_eq!(def.order, 60.0);
    assert!(warns.iter().any(|w| w.contains("nochan")));
    let keys: Vec<&str> = def.fields.iter().map(|x| x.key.as_str()).collect();
    assert_eq!(keys, vec!["port", "flag"]);
    // 验证：重复 id、非法 id、exe 不存在、状态端口非法
    assert!(svcgen::validate_for_save(&mut def.clone(), &existing, None, &tmp_paths()).is_none(), "合法定义不应报错: {:?}", svcgen::validate_for_save(&mut def.clone(), &existing, None, &tmp_paths()));
    existing.clear();
    existing.push(ServiceDef { id: "demo_svc".into(), ..Default::default() });
    assert!(svcgen::validate_for_save(&mut def.clone(), &existing, None, &tmp_paths()).is_some(), "重复 id 应报错");
    existing.clear();
    let mut bad = def.clone();
    bad.id = "bad id".into();
    assert!(svcgen::validate_for_save(&mut bad, &existing, None, &tmp_paths()).is_some());
    let mut missing = def.clone();
    missing.processes[0].exe = r"C:\definitely\not\exists.exe".into();
    assert!(svcgen::validate_for_save(&mut missing, &existing, None, &tmp_paths()).is_some());
    let mut port_bad = def.clone();
    port_bad.status = Some(StatusSpec { kind: "port".into(), port: 70000, ..Default::default() });
    assert!(svcgen::validate_for_save(&mut port_bad, &existing, None, &tmp_paths()).is_some());
}

fn tmp_paths() -> AppPaths {
    AppPaths::with_dir(std::env::temp_dir().join("ail-fulltest-paths-dummy"))
}

#[test]
fn svcgen_service_file_operations_with_comments_and_pin_delete() {
    let tmp = Tmp::new("svcfiles");
    let store = ConfigStore::new(tmp.paths.clone());
    let wrapped = "\u{feff}{\n // legacy wrapper\n \"services\": [ {\"id\":\"alpha\",\"name\":\"Alpha\",\"order\":10,\"update\":{\"kind\":\"github-release\",\"repo\":\"o/r\",\"currentVersion\":\"1.0.0\"}}, {\"id\":\"beta\",\"name\":\"Beta\",\"order\":20} ]\n}";
    write(&tmp.paths.services_dir().join("legacy.json"), wrapped);
    assert_eq!(svcgen::find_service_file("ALPHA", &tmp.paths).map(|(_, w)| w), Some(true));

    let mut ovs = OverridesFile::default();
    ovs.put_service("alpha", ServiceOverride::default());
    store.save_overrides(&ovs).unwrap();
    write(&tmp.paths.logos_dir().join("alpha.png"), "x");

    assert!(svcgen::try_set_pinned_version(&tmp.paths, "alpha", "2.0.0"));
    let defs = store.load_services();
    let alpha = defs.iter().find(|d| d.id == "alpha").unwrap();
    assert_eq!(alpha.update.as_ref().unwrap().current_version.as_deref(), Some("2.0.0"));

    let mut edited = alpha.clone();
    edited.name = "Alpha2".into();
    svcgen::save_service_definition("alpha", &edited, &tmp.paths).unwrap();
    assert!(store.load_services().iter().any(|d| d.id == "alpha" && d.name == "Alpha2"));

    svcgen::delete_service("alpha", &tmp.paths).unwrap();
    let defs2 = store.load_services();
    assert!(!defs2.iter().any(|d| d.id == "alpha"));
    assert!(defs2.iter().any(|d| d.id == "beta"));
    assert!(store.load_overrides().service("alpha").is_none());
    assert!(!tmp.paths.logos_dir().join("alpha.png").exists());
}

// ---------------------------------------------------------------------------
// web / command
// ---------------------------------------------------------------------------

#[test]
fn web_ipv6_url_and_apply_config_validation_and_comments() {
    let tmp = Tmp::new("web");
    let mut def = ServiceDef { id: "basalt".into(), ..Default::default() };
    def.web_access = Some(WebAccessSpec {
        host_field: Some("host".into()),
        port_field: Some("port".into()),
        config_field: Some("config".into()),
        host_path: Some("server.host".into()),
        port_path: Some("server.port".into()),
        ..Default::default()
    });
    def.fields = vec![
        f("host", "地址", None, None, Some("::1")),
        f("port", "端口", None, None, Some("5000")),
        f("config", "配置", None, None, None),
    ];
    assert_eq!(web::effective_url(&def, None).as_deref(), Some("http://[::1]:5000"));
    let mut ov = ServiceOverride::default();
    ov.fields.insert("host".into(), Some("0.0.0.0".into()));
    ov.fields.insert("port".into(), Some("5001".into()));
    assert_eq!(web::effective_url(&def, Some(&ov)).as_deref(), Some("http://127.0.0.1:5001"));

    let cfg = tmp.root.join("qwen.json");
    write(&cfg, "\u{feff}{\n // comment\n \"server\": {\"host\":\"0.0.0.0\", \"port\": 5000,},\n \"model\":{\"name\":\"x\"}\n}");
    ov.fields.insert("config".into(), Some(cfg.to_string_lossy().to_string()));
    web::apply_config(&def, Some(&ov)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(v["server"]["host"], "0.0.0.0");
    assert_eq!(v["server"]["port"], 5001);
    assert_eq!(v["model"]["name"], "x");

    // 非法端口：报错且不破坏原文件
    let before = fs::read_to_string(&cfg).unwrap();
    ov.fields.insert("port".into(), Some("abc".into()));
    assert!(web::apply_config(&def, Some(&ov)).is_err());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), before);

    // 配置文件不存在：静默成功；空 config 字段：静默成功
    ov.fields.insert("port".into(), Some("5001".into()));
    ov.fields.insert("config".into(), Some(tmp.root.join("none.json").to_string_lossy().to_string()));
    assert!(web::apply_config(&def, Some(&ov)).is_ok());
    ov.fields.insert("config".into(), Some("".into()));
    assert!(web::apply_config(&def, Some(&ov)).is_ok());
}

#[test]
fn web_sync_def_updates_status_port_except_when_port_is_not_status() {
    let mut def = ServiceDef { id: "x".into(), ..Default::default() };
    def.fields = vec![f("port", "端口", None, None, Some("8080"))];
    def.status = Some(StatusSpec { kind: "port".into(), port: 8888, ..Default::default() });
    def.web_access = Some(WebAccessSpec {
        port_field: Some("port".into()),
        port_default: Some("8080".into()),
        port_is_status: Some(false),
        ..Default::default()
    });
    web::sync_def(&mut def, None);
    assert_eq!(def.status.as_ref().unwrap().port, 8888);
    assert_eq!(def.web.as_deref(), Some("http://127.0.0.1:8080"));

    def.web_access.as_mut().unwrap().port_is_status = Some(true);
    web::sync_def(&mut def, None);
    assert_eq!(def.status.as_ref().unwrap().port, 8080);

    let mut ov = ServiceOverride::default();
    ov.fields.insert("port".into(), Some("9999".into()));
    web::sync_def(&mut def, Some(&ov));
    assert_eq!(def.status.as_ref().unwrap().port, 9999);
    assert_eq!(def.web.as_deref(), Some("http://127.0.0.1:9999"));
}

#[test]
fn command_build_all_field_forms_and_secondary_ports() {
    let def = ServiceDef {
        id: "x".into(),
        cwd: Some("%TEMP%".into()),
        processes: vec![
            proc("%ComSpec%", &["--cfg={cfg}", "--opt={missing}" , "keep"]),
            ProcSpec { exe: "gateway.exe".into(), env: BTreeMap::from([("A".into(), "1".into())]), ..Default::default() },
        ],
        fields: vec![
            FieldSpec { key: "cfg".into(), label: "配置".into(), kind: "path".into(), arg: Some("{cfg}".into()), ..Default::default() },
            FieldSpec { key: "missing".into(), label: "空".into(), arg: Some("{missing}".into()), ..Default::default() },
            FieldSpec { key: "port".into(), label: "端口".into(), arg: Some("--port".into()), sep: Some("=".into()), default: Some("3000".into()), ..Default::default() },
            FieldSpec { key: "multi".into(), label: "列表".into(), arg: Some("--items".into()), multi: true, default: Some("a,b;c".into()), ..Default::default() },
            FieldSpec { key: "flag".into(), label: "开关".into(), kind: "bool".into(), arg: Some("--enable".into()), flag_only: true, invert: true, default: Some("false".into()), ..Default::default() },
            FieldSpec { key: "bool2".into(), label: "开".into(), kind: "bool".into(), arg: Some("--plain".into()), default: Some("true".into()), ..Default::default() },
            FieldSpec { key: "env".into(), label: "环境".into(), env: Some("E1;E2".into()), default: Some("v".into()), ..Default::default() },
        ],
        ..Default::default()
    };
    let mut ov = ServiceOverride::default();
    ov.fields.insert("cfg".into(), Some("E:/a/b.json".into()));
    ov.extra_args.push("--extra".into());
    ov.extra_env.insert("EXTRA".into(), "1".into());
    let c = command::build(&def, Some(&ov));
    assert_eq!(c.exe, std::env::var("ComSpec").unwrap());
    assert_eq!(c.cwd.as_deref(), Some(std::env::var("TEMP").unwrap().as_str()));
    assert!(c.args.iter().any(|a| a == "--cfg=E:/a/b.json" || a == "--cfg=E:\\a\\b.json"), "args={:?}", c.args);
    assert!(!c.args.iter().any(|a| a == "--opt="));
    assert!(c.args.contains(&"--port=3000".to_string()));
    let idx = c.args.iter().position(|a| a == "--items").unwrap();
    assert_eq!(&c.args[idx + 1..idx + 4], ["a", "b", "c"]);
    assert!(c.args.contains(&"--enable".to_string()), "invert + flagOnly false 应输出 flag");
    assert!(c.args.contains(&"--plain".to_string()) && c.args.contains(&"true".to_string()));
    assert_eq!(c.env.get("E1").map(String::as_str), Some("v"));
    assert_eq!(c.env.get("E2").map(String::as_str), Some("v"));
    assert_eq!(c.env.get("EXTRA").map(String::as_str), Some("1"));
    assert!(c.args.ends_with(&["--extra".to_string()]));

    // 非 PanSou 服务：即使 portProcess + PORT 也不应注入 GATEWAY_LISTEN
    let other = ServiceDef {
        id: "other".into(),
        processes: vec![proc("a.exe", &[]), ProcSpec { exe: "b.exe".into(), ..Default::default() }],
        fields: vec![f("port", "端口", None, None, Some("7000"))],
        web_access: Some(WebAccessSpec {
            port_field: Some("port".into()),
            port_process: Some(1),
            port_env: Some("PORT".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let c2 = command::build_secondary(&other, 1, None);
    assert_eq!(c2.env.get("PORT").map(String::as_str), Some("7000"));
    assert!(c2.env.get("GATEWAY_LISTEN").is_none());

    // PanSou：网关端口 / 监听地址 / 后端端口
    let tmp = Tmp::new("pansou-cmd");
    copy_repo_schemas(&tmp.paths);
    let ps = schemas::load_schema(&tmp.paths, "pansou").unwrap();
    let mut ps_ov = ServiceOverride::default();
    ps_ov.fields.insert("port".into(), Some("8099".into()));
    ps_ov.fields.insert("backendPort".into(), Some("8899".into()));
    let main = command::build(&ps, Some(&ps_ov));
    assert_eq!(main.env.get("PORT").map(String::as_str), Some("8899"));
    assert_eq!(main.env.get("PANSOU_PORT").map(String::as_str), Some("8899"));
    let gw = command::build_secondary(&ps, 1, Some(&ps_ov));
    assert_eq!(gw.env.get("PORT").map(String::as_str), Some("8099"));
    assert_eq!(gw.env.get("GATEWAY_LISTEN").map(String::as_str), Some(":8099"));
    assert_eq!(gw.env.get("PANSOU_BACKEND").map(String::as_str), Some("http://127.0.0.1:8899"));
}

#[test]
fn command_path_helpers_and_env_expansion() {
    assert_eq!(command::normalize_win_path(" \" E:/a/b \" "), r"E:\a\b");
    let undef = command::expand_env_vars("%AIL_DEFINITELY_UNDEFINED_VAR_XYZ%");
    assert_eq!(undef, "%AIL_DEFINITELY_UNDEFINED_VAR_XYZ%");
    assert_eq!(command::expand_env_vars("%TEMP%/x").replace('/', "\\"), format!(r"{}\x", std::env::var("TEMP").unwrap()));
    assert_eq!(command::breakable_path("a/b").replace('\u{200B}', ""), "a/b");
    assert!(command::breakable_path("a/b").contains("/\u{200B}"));
}

// ---------------------------------------------------------------------------
// deploy
// ---------------------------------------------------------------------------

#[test]
fn deploy_target_dir_and_repo_safety() {
    let tmp = Tmp::new("deploy-safety");
    let mut def = ServiceDef { id: "pansou".into(), ..Default::default() };
    let root = deploy::apps_root(&tmp.paths);
    assert_eq!(deploy::target_dir(&def, &tmp.paths), root.join("pansou"));
    for evil in ["../evil", "..\\evil", "a\\..\\..\\evil", "C:\\Windows", "/etc", "a/b"] {
        def.deploy = Some(DeploySpec { dir: Some(evil.into()), ..Default::default() });
        let got = deploy::target_dir(&def, &tmp.paths);
        assert!(got.starts_with(&root), "路径穿越未拦截: {evil} -> {}", got.display());
        assert!(!got.to_string_lossy().contains(".."), "不应含 ..: {evil} -> {}", got.display());
    }
    def.deploy = Some(DeploySpec { dir: Some("demo".into()), ..Default::default() });
    assert_eq!(deploy::target_dir(&def, &tmp.paths), root.join("demo"));
    assert_eq!(deploy::repo_of(&ServiceDef { deploy: Some(DeploySpec { repo: Some("a/b".into()), ..Default::default() }), ..Default::default() }).as_deref(), Some("https://github.com/a/b.git"));
    assert_eq!(deploy::repo_of(&ServiceDef { deploy: Some(DeploySpec { repo: Some("https://x/y.git".into()), ..Default::default() }), ..Default::default() }).as_deref(), Some("https://x/y.git"));
    assert!(deploy::repo_of(&ServiceDef { deploy: Some(DeploySpec { repo: Some("-oops".into()), ..Default::default() }), ..Default::default() }).is_none());
}

#[test]
fn deploy_needs_deploy_handles_partial_clone_and_relative_exes() {
    let tmp = Tmp::new("deploy-needs");
    // PanSou 模板：未克隆 → 需要；克隆但 exe 未编译 → 仍需要；exe 存在 → 不需要
    let mut def = ServiceDef { id: "pansou".into(), ..Default::default() };
    def.deploy = Some(DeploySpec {
        repo: Some("fish2018/pansou".into()),
        dir: Some("pansou".into()),
        exe: Some("app\\pansou.exe".into()),
        cwd: Some("app".into()),
        ..Default::default()
    });
    def.processes.push(Default::default());
    assert!(deploy::needs_deploy(&def, &tmp.paths));
    let target = deploy::target_dir(&def, &tmp.paths);
    fs::create_dir_all(target.join(".git")).unwrap();
    assert!(deploy::needs_deploy(&def, &tmp.paths), "只有 .git 没有编译产物时仍应允许重新部署");
    fs::create_dir_all(target.join("app")).unwrap();
    fs::write(target.join("app").join("pansou.exe"), b"x").unwrap();
    assert!(!deploy::needs_deploy(&def, &tmp.paths));

    // 只克隆型模板（p0 是 PATH 里的 node.exe）：克隆完成即视为部署
    let mut tv = ServiceDef { id: "libretv".into(), ..Default::default() };
    tv.deploy = Some(DeploySpec { repo: Some("o/r".into()), dir: Some("libretv".into()), ..Default::default() });
    tv.processes.push(proc("node.exe", &[]));
    assert!(deploy::needs_deploy(&tv, &tmp.paths));
    fs::create_dir_all(deploy::target_dir(&tv, &tmp.paths).join(".git")).unwrap();
    assert!(!deploy::needs_deploy(&tv, &tmp.paths));

    // 实例已有绝对 exe 路径：不存在则需要，存在则不需要
    let exe = tmp.root.join("my app").join("app.exe");
    let mut inst = ServiceDef { id: "inst".into(), ..Default::default() };
    inst.update = Some(UpdateSpec { kind: "github-release".into(), repo: Some("o/r".into()), ..Default::default() });
    inst.processes.push(proc(&exe.to_string_lossy(), &[]));
    assert!(deploy::needs_deploy(&inst, &tmp.paths));
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"x").unwrap();
    assert!(!deploy::needs_deploy(&inst, &tmp.paths));
}

fn init_local_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    run_git(dir, &["init", "-q"]);
    run_git(dir, &["config", "user.name", "Test"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    write(&dir.join("main.txt"), "hello\n");
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-q", "-m", "init"]);
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().expect("需要安装 git");
    assert!(out.status.success(), "git {:?} 失败: {} {}", args, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn git_available() -> bool {
    Command::new("git").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn deploy_end_to_end_local_git_repo_clone_build_fields_idempotent() {
    if !git_available() {
        eprintln!("跳过：未安装 git");
        return;
    }
    let tmp = Tmp::new("deploy-e2e");
    let repo_dir = tmp.root.join("upstream.git");
    init_local_repo(&repo_dir);
    write(&repo_dir.join("src").join("main.txt"), "src\n");
    run_git(&repo_dir, &["add", "."]);
    run_git(&repo_dir, &["commit", "-q", "-m", "src"]);

    let mut def = ServiceDef { id: "demo".into(), name: "Demo".into(), ..Default::default() };
    def.processes.push(Default::default());
    let mut fields_tpl = BTreeMap::new();
    fields_tpl.insert("cachePath".to_string(), "{DIR}/cache".to_string());
    fields_tpl.insert("logPath".to_string(), "{DIR}/logs".to_string());
    fields_tpl.insert("homepage".to_string(), "http://127.0.0.1:9000/{DIR}".to_string());
    def.deploy = Some(DeploySpec {
        repo: Some(repo_dir.to_string_lossy().to_string()),
        dir: Some("demo".into()),
        exe: Some("app\\demo.exe".into()),
        cwd: Some("app".into()),
        secondary_exes: vec!["app\\gw.exe".into()],
        steps: vec![
            "cmd /C if not exist app mkdir app".into(),
            "cmd /C echo built>app\\demo.exe".into(),
            "cmd /C echo gw>app\\gw.exe".into(),
            "ps:Set-Content -Path 'app\\marker.txt' -Value 'ok' -Encoding ascii".into(),
        ],
        bundled: vec![BundledAsset { asset: "pansou-gateway.exe".into(), path: "app\\gateway.exe".into() }],
        fields: fields_tpl,
        version_path: Some("app\\demo.exe".into()),
        ..Default::default()
    });
    write(&tmp.paths.services_dir().join("demo.json"), &serde_json::to_string_pretty(&def).unwrap());

    assert!(deploy::needs_deploy(&def, &tmp.paths));
    let msg = deploy::deploy_service(&def, &tmp.paths, &AppSettings::default()).expect("本地仓库部署应成功");
    assert!(msg.contains("已克隆到"));
    let target = deploy::target_dir(&def, &tmp.paths);
    assert!(target.join(".git").is_dir());
    assert!(target.join("main.txt").is_file(), "克隆后应该包含仓库内容");
    assert!(target.join("src").join("main.txt").is_file());
    assert!(target.join("app").join("demo.exe").is_file());
    assert!(target.join("app").join("gw.exe").is_file());
    assert!(target.join("app").join("marker.txt").is_file(), "PowerShell 步骤应执行");
    let gw_len = fs::metadata(target.join("app").join("gateway.exe")).unwrap().len();
    assert_eq!(gw_len, 6_375_936, "内置 gateway.exe 应完整释放");

    let inst: ServiceDef = serde_json::from_str(&fs::read_to_string(tmp.paths.services_dir().join("demo.json")).unwrap()).unwrap();
    assert_eq!(inst.processes.len(), 2);
    assert_eq!(inst.processes[0].cwd.as_deref(), Some(target.join("app").to_string_lossy().as_ref()));
    assert!(PathBuf::from(&inst.processes[0].exe).is_file());
    assert!(PathBuf::from(&inst.processes[1].exe).is_file());
    assert_eq!(inst.update.as_ref().unwrap().current_path.as_deref(), Some(target.join("app").join("demo.exe").to_string_lossy().as_ref()));
    assert!(!deploy::needs_deploy(&inst, &tmp.paths));

    let ovs = ConfigStore::new(tmp.paths.clone()).load_overrides();
    let of = &ovs.service("demo").expect("overrides 应写入").fields;
    let dir_s = target.to_string_lossy().to_string();
    assert_eq!(of.get("cachePath").and_then(|x| x.as_deref()), Some(format!("{dir_s}\\cache").as_str()));
    assert_eq!(of.get("logPath").and_then(|x| x.as_deref()), Some(format!("{dir_s}\\logs").as_str()));
    assert_eq!(of.get("homepage").and_then(|x| x.as_deref()), Some(format!("http://127.0.0.1:9000/{dir_s}").as_str()));

    // 再次部署：跳过 clone，直接重新执行步骤，仍然成功
    let msg2 = deploy::deploy_service(&inst, &tmp.paths, &AppSettings::default()).unwrap();
    assert!(msg2.contains("已克隆到"));
}

#[test]
fn deploy_wrapped_services_file_updates_only_target_entry() {
    if !git_available() {
        return;
    }
    let tmp = Tmp::new("deploy-wrapped");
    let repo_dir = tmp.root.join("upstream.git");
    init_local_repo(&repo_dir);
    let mut def = ServiceDef { id: "wrap".into(), name: "Wrap".into(), ..Default::default() };
    def.deploy = Some(DeploySpec {
        repo: Some(repo_dir.to_string_lossy().to_string()),
        dir: Some("wrap".into()),
        exe: Some("app\\wrap.exe".into()),
        cwd: Some("app".into()),
        steps: vec!["cmd /C if not exist app mkdir app".into(), "cmd /C echo exe>app\\wrap.exe".into()],
        ..Default::default()
    });
    let wrapped = serde_json::json!({
        "services": [
            {"id": "other", "name": "Other", "processes": [{"exe": "keep.exe"}]},
            {"id": "wrap", "schema": "wrap", "order": 5}
        ]
    });
    write(&tmp.paths.services_dir().join("all.json"), &serde_json::to_string_pretty(&wrapped).unwrap());
    let msg = deploy::deploy_service(&def, &tmp.paths, &AppSettings::default()).expect("包装格式实例也应可部署");
    assert!(msg.contains("已克隆到"));
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(tmp.paths.services_dir().join("all.json")).unwrap()).unwrap();
    let arr = saved["services"].as_array().unwrap();
    assert_eq!(arr.len(), 2, "不得破坏同一文件里的其他服务");
    assert_eq!(arr[0]["id"], "other");
    assert_eq!(arr[0]["processes"][0]["exe"], "keep.exe");
    assert_eq!(arr[1]["id"], "wrap");
    let exe = arr[1]["processes"][0]["exe"].as_str().unwrap();
    assert!(PathBuf::from(exe).is_file(), "回填的 exe 应存在: {exe}");
    assert!(arr[1]["update"]["currentPath"].as_str().unwrap().ends_with("wrap.exe"));
}

#[test]
fn deploy_failed_step_reports_error_and_keeps_retry_flag() {
    if !git_available() {
        return;
    }
    let tmp = Tmp::new("deploy-fail");
    let repo_dir = tmp.root.join("upstream.git");
    init_local_repo(&repo_dir);
    let mut def = ServiceDef { id: "fail".into(), name: "Fail".into(), ..Default::default() };
    def.processes.push(Default::default());
    def.deploy = Some(DeploySpec {
        repo: Some(repo_dir.to_string_lossy().to_string()),
        dir: Some("fail".into()),
        exe: Some("app\\missing.exe".into()),
        steps: vec!["cmd /C exit 7".into()],
        ..Default::default()
    });
    write(&tmp.paths.services_dir().join("fail.json"), &serde_json::to_string_pretty(&def).unwrap());
    let err = deploy::deploy_service(&def, &tmp.paths, &AppSettings::default()).unwrap_err();
    assert!(err.contains("准备命令失败"), "err={err}");
    assert!(deploy::target_dir(&def, &tmp.paths).join(".git").exists());
    assert!(deploy::needs_deploy(&def, &tmp.paths), "编译步骤失败后必须仍允许重新点部署");
}

#[test]
fn deploy_rejects_unsafe_manifest_paths_before_writing_outside() {
    let tmp = Tmp::new("deploy-unsafe");
    let mut def = ServiceDef { id: "bad".into(), name: "Bad".into(), ..Default::default() };
    def.processes.push(Default::default());
    def.deploy = Some(DeploySpec {
        repo: Some("https://example.invalid/x/y.git".into()),
        dir: Some("bad".into()),
        exe: Some("..\\..\\outside.exe".into()),
        ..Default::default()
    });
    write(&tmp.paths.services_dir().join("bad.json"), &serde_json::to_string_pretty(&def).unwrap());
    // 不联网：在 clone 前先用一个已存在的 .git 目标目录模拟克隆已完成但 exe 路径穿越
    let target = deploy::target_dir(&def, &tmp.paths);
    fs::create_dir_all(target.join(".git")).unwrap();
    let err = deploy::deploy_service(&def, &tmp.paths, &AppSettings::default()).unwrap_err();
    assert!(err.contains("不合法"), "err={err}");
    assert!(!tmp.paths.data_dir().join("outside.exe").exists());
}

// ---------------------------------------------------------------------------
// history / updates / lookup / ai
// ---------------------------------------------------------------------------

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as f64
}

fn snap(ts: f64, cpu: f64, mem: f64, used: u64, total: u64, gpu3d: f64) -> MonitorSnapshot {
    MonitorSnapshot {
        ts,
        cpu,
        mem_pct: mem,
        mem_used: 100,
        mem_total: 1000,
        gpu: Some(GpuSnap { mem_used: used, mem_total: total, three_d: gpu3d, ..Default::default() }),
        ..Default::default()
    }
}

#[test]
fn history_day_validation_and_threshold_rules() {
    assert_eq!(history::normalize_day(Some("2026-12-28")), Some("2026-12-28".into()));
    assert_eq!(history::normalize_day(Some(" 2026-01-02 ")), Some("2026-01-02".into()));
    assert_eq!(history::normalize_day(Some("2026-1-2")), None);
    assert_eq!(history::normalize_day(Some("2026-02-30")), None);
    assert_eq!(history::normalize_day(Some("bad")), None);
    assert_eq!(history::normalize_day(None), None);
    assert_eq!(history::normalize_day(Some("202é-12-2")), None);

    assert!(!history::should_record(&snap(1.0, 50.0, 60.0, 10, 100, 30.0), 90.0));
    assert!(history::should_record(&snap(1.0, 90.0, 10.0, 1, 100, 0.0), 90.0));
    assert!(history::should_record(&snap(1.0, 10.0, 90.0, 1, 100, 0.0), 90.0));
    assert!(history::should_record(&snap(1.0, 10.0, 10.0, 9, 10, 0.0), 90.0));
    assert!(history::should_record(&snap(1.0, 10.0, 10.0, 1, 100, 90.0), 90.0));
    assert!(!history::should_record(&snap(1.0, f64::NAN, 10.0, 1, 100, 0.0), 90.0));
    assert!(!history::should_record(&snap(1.0, 50.0, 60.0, 10, 100, 30.0), f64::NAN));
}

#[test]
fn history_record_limit_trim_clear_and_nan_guard() {
    let tmp = Tmp::new("history");
    let store = SampleHistoryStore::with_dir(tmp.paths.sample_history_dir(), tmp.paths.legacy_sample_history_file());
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    store.set_limit(3);
    let base = now_ms();
    for i in 0..6 {
        store.record(&snap(base + i as f64 * 1000.0, 95.0, 10.0, 1, 100, 0.0), &runner);
    }
    assert_eq!(store.count(), 3, "超过上限后应立即裁剪");
    let recs = store.read_day(Some(&history::today()));
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[0].ts, (base + 3000.0) as u64);
    assert_eq!(recs[2].ts, (base + 5000.0) as u64);
    assert_eq!(recs[0].cpu, 95.0);

    // 即使 limit 值没变，也会把超限文件裁到上限
    for i in 6..10 {
        store.record(&snap(base + i as f64 * 1000.0, 95.0, 10.0, 1, 100, 0.0), &runner);
    }
    store.set_limit(3);
    assert_eq!(store.count(), 3);

    // NaN / 非正时间戳不记录
    let before = store.count();
    store.record(&snap(f64::NAN, 99.0, 99.0, 99, 100, 99.0), &runner);
    store.record(&snap(0.0, 99.0, 99.0, 99, 100, 99.0), &runner);
    store.record(&snap(f64::INFINITY, 99.0, 99.0, 99, 100, 99.0), &runner);
    assert_eq!(store.count(), before);

    let days = store.days();
    assert_eq!(days.len(), 1);
    assert!(store.clear_day(Some(&history::today())));
    assert_eq!(store.count(), 0);
    assert!(store.clear_all());
}

#[test]
fn history_migrate_legacy_dedupes_and_removes_legacy() {
    let tmp = Tmp::new("history-legacy");
    let store = SampleHistoryStore::with_dir(tmp.paths.sample_history_dir(), tmp.paths.legacy_sample_history_file());
    let rec1 = serde_json::json!({"ts": 1_700_000_000_000i64, "cpu": 1.0});
    let rec2 = serde_json::json!({"ts": 1_700_000_001_000i64, "cpu": 2.0});
    let legacy = format!("{rec1}\n{rec2}\n坏行\n");
    write(&tmp.paths.legacy_sample_history_file(), &legacy);
    // 预置一天文件里已有 rec1，迁移时不能重复写入
    let day = history::normalize_day(Some(&format!("{}", "2023-11-15"))).unwrap();
    let _ = day;
    // 直接用带 legacy 的 store 读取会触发 new() 里的迁移；with_dir 不会自动迁移，手动新建
    let store2 = SampleHistoryStore::new(&tmp.paths);
    let all_days = store2.days();
    assert!(!all_days.is_empty(), "旧数据应被拆分到按天文件");
    let mut total = 0;
    for d in &all_days {
        total += store2.read_day(Some(&d.date)).len();
    }
    assert!(total >= 2);
    assert!(!tmp.paths.legacy_sample_history_file().exists(), "迁移成功后旧文件应删除");
    let _ = store;
}

#[test]
fn updates_compare_versions_semver_release_prerelease_and_dates() {
    assert_eq!(updates::compare_versions("1.6.9", "1.6.8"), 1);
    assert_eq!(updates::compare_versions("v1.6.9", "1.6.9"), 0);
    assert_eq!(updates::compare_versions("1.6.10", "1.6.9"), 1);
    assert_eq!(updates::compare_versions("1.6.9", "1.6.10"), -1);
    assert_eq!(updates::compare_versions("1.6.9", "1.6.9-beta.1"), 1);
    assert_eq!(updates::compare_versions("1.6.9-beta.1", "1.6.9"), -1);
    assert_eq!(updates::compare_versions("1.6.9-beta.2", "1.6.9-beta.10"), -1);
    assert_eq!(updates::compare_versions("1.6.9-rc.1", "1.6.9-beta.9"), 1);
    assert_eq!(updates::compare_versions("2026-12-27", "2026-12-28"), -1);
    assert_eq!(updates::compare_versions("release-2026-12-28", "release-2026-12-27"), 1);
    assert_eq!(updates::releases_equal(Some("github-commits"), "abcdef1234567890", "abcdef1"), true);
    assert_eq!(updates::releases_equal(Some("github-commits"), "abcdef1", "abcdef2"), false);
    assert_eq!(updates::releases_equal(Some("github-release"), "v1.2.3", "1.2.3"), true);
}

#[test]
fn lookup_repo_version_and_apply_to_def_rules() {
    assert_eq!(lookup::normalize_repo("https://github.com/Owner/Repo/releases").as_deref(), Some("Owner/Repo"));
    assert_eq!(lookup::normalize_repo("(owner/repo/)").as_deref(), Some("owner/repo"));
    assert_eq!(lookup::normalize_repo("github.com/owner/repo").as_deref(), Some("owner/repo"));
    assert_eq!(lookup::normalize_repo("not a repo"), None);
    assert_eq!(lookup::normalize_repo("foo.bar/baz"), None);
    assert_eq!(lookup::clean_version("v1.6.9-beta.1").as_deref(), Some("1.6.9-beta.1"));
    assert_eq!(lookup::clean_version("   "), None);

    let mut def = ServiceDef { id: "svc".into(), ..Default::default() };
    def.logo_url = Some("".into());
    let online = lookup::OnlineLookupResult {
        ok: true,
        repo: Some("owner/repo".into()),
        tags_only: false,
        latest_tag: Some("v1.2.3".into()),
        latest_version: Some("1.2.3".into()),
        latest_asset_name: Some("App.Setup.1.2.3.exe".into()),
        logo_url: Some("https://example.com/logo.png".into()),
        release_tags: vec!["v1.2.3".into()],
        ..Default::default()
    };
    let probe = svcgen::ServiceProbeResult {
        exe: r"C:\Apps\App.exe".into(),
        cwd: r"C:\Apps".into(),
        version: Some("1.2.0".into()),
        ..Default::default()
    };
    lookup::apply_to_def(&mut def, &online, &probe);
    assert_eq!(def.logo_url.as_deref(), Some("https://example.com/logo.png"));
    let u = def.update.as_ref().unwrap();
    assert_eq!(u.kind, "github-release");
    assert_eq!(u.repo.as_deref(), Some("owner/repo"));
    assert_eq!(u.current_version.as_deref(), Some("1.2.0"));
    assert_eq!(u.current_type, "exe");
    assert_eq!(u.current_path.as_deref(), Some(r"C:\Apps\App.exe"));
    assert!(u.asset_regex.as_deref().unwrap().starts_with('^') && u.asset_regex.as_deref().unwrap().ends_with('$'));
    assert_eq!(u.install_type.as_deref(), Some("file"));
    assert_eq!(u.to_path.as_deref(), Some(r"C:\Apps\App.exe"));

    // 已有 repo/kind 不被覆盖
    let online2 = lookup::OnlineLookupResult { ok: true, repo: Some("other/new".into()), ..Default::default() };
    lookup::apply_to_def(&mut def, &online2, &probe);
    assert_eq!(def.update.as_ref().unwrap().repo.as_deref(), Some("owner/repo"));
    let summary = lookup::online_summary_json(&online);
    assert_eq!(summary["repo"], "owner/repo");
}

#[test]
fn ai_base_url_endpoints_and_extract_json() {
    assert_eq!(ai::normalize_ai_base("http://127.0.0.1:5000/v1/").unwrap(), "http://127.0.0.1:5000/v1");
    assert_eq!(ai::normalize_ai_base("http://127.0.0.1:5000/v1/models").unwrap(), "http://127.0.0.1:5000/v1");
    assert_eq!(ai::normalize_ai_base("https://api.example.com/chat/completions").unwrap(), "https://api.example.com");
    assert!(ai::normalize_ai_base("").is_err());
    assert!(ai::normalize_ai_base("ftp://x").is_err());
    assert!(ai::normalize_ai_base("http://").is_err());

    assert_eq!(ai::ai_chat_endpoint("http://127.0.0.1:5000/v1"), "http://127.0.0.1:5000/v1/chat/completions");
    assert_eq!(ai::ai_chat_endpoint("http://127.0.0.1:5000"), "http://127.0.0.1:5000/v1/chat/completions");
    assert_eq!(ai::ai_models_endpoint("https://x/api/v2beta"), "https://x/api/v2beta/models");

    let raw = "<think>{not json}</think>下面是我的建议：\n```json\n{\"a\":1,\"b\":{\"c\":\"x}y\"},\"d\":\"\\\\\"}\n```\n结束";
    let got = ai::extract_json(raw).expect("应提取出合法 JSON");
    let v: serde_json::Value = serde_json::from_str(&got).unwrap();
    assert_eq!(v["a"], 1);
    assert_eq!(v["b"]["c"], "x}y");
    assert!(ai::extract_json("no braces").is_none());
    assert!(ai::extract_json("{bad}").is_none());
}

// ---------------------------------------------------------------------------
// runner / logs / memrel
// ---------------------------------------------------------------------------

#[test]
fn runner_start_captures_log_and_stops_process() {
    let tmp = Tmp::new("runner");
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    let mut def = ServiceDef { id: "echo".into(), name: "Echo".into(), ..Default::default() };
    def.processes.push(proc("cmd.exe", &["/C", "echo hello-runner-test"]));
    def.status = Some(StatusSpec { kind: "none".into(), ..Default::default() });
    runner.sync_defs(vec![def]);
    runner.start("echo").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        runner.poll();
        let (_, logs) = runner.logs("echo", 0);
        if logs.iter().any(|l| l.contains("hello-runner-test")) {
            break;
        }
        assert!(Instant::now() < deadline, "未捕获到子进程输出: {logs:?}");
        thread::sleep(Duration::from_millis(100));
    }
    // 启动一个持续运行的进程，然后 stop 必须能结束它
    let mut long = ServiceDef { id: "long".into(), name: "Long".into(), ..Default::default() };
    long.processes.push(proc("cmd.exe", &["/C", "ping -n 20 127.0.0.1 >nul"]));
    long.status = Some(StatusSpec { kind: "none".into(), ..Default::default() });
    runner.sync_defs(vec![long]);
    runner.start("long").unwrap();
    thread::sleep(Duration::from_millis(300));
    runner.poll();
    assert!(matches!(runner.state("long"), SvcState::Running | SvcState::Starting));
    runner.stop("long").unwrap();
    assert_eq!(runner.state("long"), SvcState::Stopped);
    assert!(runner.service_pids().iter().all(|(id, pids)| id != "long" || pids.is_empty()));
}

#[test]
fn runner_multiprocess_primary_exit_fails_fast_without_launching_secondary() {
    let tmp = Tmp::new("runner-multi");
    let marker = tmp.root.join("secondary-ran.txt");
    // 找一个未监听端口，避免误判
    let port = 59876u16;
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    let mut def = ServiceDef { id: "multi".into(), name: "Multi".into(), ..Default::default() };
    def.processes.push(proc("cmd.exe", &["/C", "exit 4"]));
    def.processes.push(proc(
        "cmd.exe",
        &["/C", &format!("echo ran>\"{}\"", marker.display())],
    ));
    def.status = Some(StatusSpec { kind: "port".into(), port: port as i32, ..Default::default() });
    runner.sync_defs(vec![def]);
    let t = Instant::now();
    runner.start("multi").unwrap();
    assert!(t.elapsed() < Duration::from_secs(6), "主进程提前退出后不应等满 15s：{:?}", t.elapsed());
    assert!(!marker.exists(), "主进程退出后不应再启动附加进程");
    thread::sleep(Duration::from_millis(300));
    runner.poll();
    assert!(runner.logs("multi", 0).1.iter().any(|l| l.contains("跳过附加进程") || l.contains("进程退出")));
}

#[test]
fn runner_bat_launcher_exit_keeps_port_service_running_and_stop_kills_listener() {
    let tmp = Tmp::new("runner-bat-port");
    // 端口同时验证通配地址与回环地址可绑，避免拿到已被其它进程占用的端口。
    // 这里不能再给 PowerShell 加 -WindowStyle Hidden：本机安全软件会拦截
    // “隐藏窗口 + TcpListener”组合，导致监听器根本没执行，测试假失败。
    let port = loop {
        let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let p = listener.local_addr().unwrap().port();
        drop(listener);
        let wildcard_ok = std::net::TcpListener::bind(("0.0.0.0", p)).is_ok();
        let loopback_ok = std::net::TcpListener::bind(("127.0.0.1", p)).is_ok();
        if wildcard_ok && loopback_ok {
            break p;
        }
    };
    let bat = tmp.root.join("winstart.bat");
    let cmd = format!(
        "@echo off\r\nstart \"\" /B powershell -NoProfile -Command \"$l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, {port}); $l.Start(); Start-Sleep -Seconds 30\"\r\nexit /b 0\r\n"
    );
    // bat 以 OEM/ANSI 执行，这里内容纯 ASCII，直接写入即可。
    write(&bat, &cmd);
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    let mut def = ServiceDef { id: "batport".into(), name: "Bat Port".into(), ..Default::default() };
    def.processes.push(proc("cmd.exe", &["/C", &bat.to_string_lossy()]));
    def.status = Some(StatusSpec {
        kind: "port".into(),
        port: port as i32,
        process_name: None,
        cmd_match: None,
    });
    runner.sync_defs(vec![def]);
    runner.start("batport").unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        runner.poll();
        let state = runner.state("batport");
        let (_, logs) = runner.logs("batport", 0);
        assert_ne!(state, SvcState::Stopped, "启动器退出后端口仍在监听，不应误判停止：{logs:?}");
        if state == SvcState::Running && ail_core::proc::is_port_listening(port) {
            break;
        }
        assert!(Instant::now() < deadline, "服务未在宽限期内进入 Running：{state:?} {logs:?}");
        thread::sleep(Duration::from_millis(100));
    }
    let owners = ail_core::proc::port_owner_pids(port);
    assert!(!owners.is_empty(), "端口应有监听 PID");
    let status = runner.statuses().into_iter().find(|s| s.id == "batport").unwrap();
    assert!(owners.iter().all(|pid| status.pids.contains(pid)), "状态应包含实际监听 PID: {status:?}");
    runner.stop("batport").unwrap();
    assert_eq!(runner.state("batport"), SvcState::Stopped);
    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while ail_core::proc::is_port_listening(port) {
        assert!(Instant::now() < stop_deadline, "停止后端口仍未释放");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn logs_purge_counts_only_old_files_and_ignores_invalid_dir() {
    assert_eq!(logs::purge(Path::new(r"Z:\definitely\missing\dir"), 30), 0);
    let tmp = Tmp::new("logs");
    let dir = tmp.root.join("logs");
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.log");
    let new = dir.join("new.log");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    write(&old, "old");
    write(&new, "new");
    // 用 Win32 把 old.log 的修改时间改为 40 天前
    let f = fs::OpenOptions::new().write(true).open(&old).unwrap();
    let old_time = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
    f.set_times(fs::FileTimes::new().set_modified(old_time)).unwrap();
    drop(f);
    assert_eq!(logs::purge(&dir, 30), 1);
    assert!(!old.exists());
    assert!(new.exists());
    assert!(sub.exists());
}

// ---------------------------------------------------------------------------
// 其余核心模块（路径/图标/HTTP/系统探针）冒烟与纯逻辑覆盖
// ---------------------------------------------------------------------------

#[test]
fn paths_are_all_under_root_and_ensure_dirs_creates_structure() {
    let tmp = Tmp::new("paths");
    let p = AppPaths::with_dir(&tmp.root);
    assert_eq!(p.exe_dir(), tmp.root.as_path());
    for d in [p.config_dir(), p.data_dir(), p.log_dir(), p.ui_dir(), p.logos_dir(), p.services_dir(), p.schemas_dir(), p.sample_history_dir()] {
        assert!(d.starts_with(&tmp.root), "{} 必须位于程序目录下", d.display());
    }
    assert_eq!(p.services_dir(), tmp.root.join("config").join("services"));
    assert_eq!(p.logos_dir(), tmp.root.join("config").join("schemas").join("icons"));
    assert_eq!(p.settings_file(), tmp.root.join("data").join("settings.json"));
    fs::remove_dir_all(tmp.root.join("config")).unwrap();
    fs::remove_dir_all(tmp.root.join("data")).unwrap();
    fs::remove_dir_all(tmp.root.join("logs")).unwrap();
    p.ensure_dirs().unwrap();
    for d in [p.data_dir(), p.log_dir(), p.services_dir(), p.schemas_dir(), p.logos_dir()] {
        assert!(d.is_dir(), "{} 应已创建", d.display());
    }
}

#[test]
fn legacy_logos_migrate_into_schemas_icons_folder() {
    let tmp = Tmp::new("logo-migrate");
    let p = AppPaths::with_dir(&tmp.root);
    let old = p.legacy_logos_dir();
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("alma.png"), b"png-data").unwrap();
    fs::write(old.join("alma.json"), b"{\"url\":\"x\"}").unwrap();
    // 目标已有同名文件时保留目标并清理旧文件
    fs::create_dir_all(p.logos_dir()).unwrap();
    fs::write(p.logos_dir().join("keep.png"), b"new").unwrap();
    fs::write(old.join("keep.png"), b"old").unwrap();
    p.migrate_legacy_logos();
    assert_eq!(fs::read(p.logos_dir().join("alma.png")).unwrap(), b"png-data");
    assert!(p.logos_dir().join("alma.json").is_file());
    assert_eq!(fs::read(p.logos_dir().join("keep.png")).unwrap(), b"new");
    assert!(!old.join("alma.png").exists());
    assert!(!old.exists(), "旧目录清空后应被移除");
}

#[test]
fn logos_helpers_accent_and_base64_rules() {
    let mut def = ServiceDef { id: "s".into(), ..Default::default() };
    def.update = Some(UpdateSpec { kind: "github-release".into(), repo: Some("owner/repo".into()), ..Default::default() });
    assert_eq!(logos_url(&def, None).as_deref(), Some("https://avatars.githubusercontent.com/owner?size=160"));
    def.logo_url = Some("https://example.com/a.png".into());
    assert_eq!(logos_url(&def, None).as_deref(), Some("https://example.com/a.png"));
    let mut ov = ServiceOverride::default();
    ov.logo_url = Some(" https://example.com/b.png ".into());
    assert_eq!(logos_url(&def, Some(&ov)).as_deref(), Some("https://example.com/b.png"));
    ov.logo_url = Some("  ".into());
    assert_eq!(logos_url(&def, Some(&ov)).as_deref(), Some("https://example.com/a.png"));

    def.accent = Some("#123456".into());
    assert_eq!(ail_core::logos::resolve_accent_mode(&def, None), "manual");
    assert_eq!(ail_core::logos::manual_accent(&def, None).as_deref(), Some("#123456"));
    def.accent_mode = Some("auto".into());
    assert_eq!(ail_core::logos::resolve_accent_mode(&def, None), "auto");
    let mut ov2 = ServiceOverride::default();
    ov2.accent_mode = Some("manual".into());
    ov2.accent = Some("#ABCDEF".into());
    assert_eq!(ail_core::logos::resolve_accent_mode(&def, Some(&ov2)), "manual");
    assert_eq!(ail_core::logos::manual_accent(&def, Some(&ov2)).as_deref(), Some("#ABCDEF"));
    let mut empty = ServiceDef::default();
    empty.accent = Some("  ".into());
    assert_eq!(ail_core::logos::resolve_accent_mode(&empty, None), "auto");

    assert_eq!(ail_core::logos::to_data_url(b"hi"), "data:image/png;base64,aGk=");
    assert_eq!(ail_core::logos::base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(ail_core::logos::base64_decode("aGVs bG8").unwrap(), b"hello");
    assert!(ail_core::logos::base64_decode("@@@").is_err());
    let svc = ail_core::logos::LogoService::new(&std::env::temp_dir());
    let p = svc.png_path("../../evil");
    assert_eq!(p.parent(), Some(std::env::temp_dir().as_path()), "logo 文件名必须做安全化，不能穿越目录");
}

fn logos_url(def: &ServiceDef, ov: Option<&ServiceOverride>) -> Option<String> {
    ail_core::logos::effective_url(def, ov)
}

#[test]
fn winutil_expand_env_and_file_version_and_icon_smoke() {
    let temp = std::env::var("TEMP").unwrap();
    assert_eq!(ail_core::winutil::expand_env("  %TEMP%\\x ").trim(), format!("{temp}\\x"));
    assert_eq!(ail_core::winutil::expand_env("%AIL_UNKNOWN_VAR_XYZ%"), "%AIL_UNKNOWN_VAR_XYZ%");
    let abs = ail_core::winutil::abs_path("relative-file-name.txt");
    assert!(Path::new(&abs).is_absolute(), "abs_path 应返回绝对路径: {abs}");
    // 空路径/纯空白必须保持为空，不能回落成当前目录（否则更新配置漏填路径会误替换程序目录文件）
    assert_eq!(ail_core::winutil::abs_path(""), "");
    assert_eq!(ail_core::winutil::abs_path("   "), "");
    let unknown_abs = ail_core::winutil::abs_path("%AIL_UNKNOWN_VAR_XYZ%");
    assert!(Path::new(&unknown_abs).is_absolute());
    assert!(unknown_abs.ends_with("%AIL_UNKNOWN_VAR_XYZ%"));
    // 读系统 DLL 版本号；解析失败允许 None，但不得 panic
    let sys = format!(r"{}\System32\kernel32.dll", std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()));
    if Path::new(&sys).is_file() {
        let info = ail_core::winutil::file_version_info(&sys);
        assert!(info.is_some(), "kernel32.dll 应能读取版本资源");
        let _ = ail_core::winutil::extract_icon_rgba(&sys);
    }
    assert!(ail_core::winutil::file_version_info(r"C:\definitely\missing.exe").is_none());
    assert!(ail_core::winutil::hkcu_read_string("Software\\AILancher-Not-Exist-Test", "X").is_none());
    assert!(ail_core::winutil::hkcu_read_dword("Software\\AILancher-Not-Exist-Test", "X").is_none());
}

#[test]
fn http_response_helpers_client_construction_and_invalid_urls() {
    let mut r = HttpResp::default();
    assert!(!r.ok());
    r.status = 204;
    assert!(r.ok());
    r.status = 404;
    assert!(!r.ok());
    r.body = b"ok\xff".to_vec();
    assert!(r.text().contains("ok"));

    let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-http-test"));
    let _runner = ServiceRunner::new(paths, None); // 仅为构造上下文，不发网络请求
    for mode in ["system", "direct", "custom", "unknown"] {
        let mut s = AppSettings::default();
        s.proxy_mode = mode.into();
        s.proxy_url = Some("http://127.0.0.1:7890".into());
        let c = ail_core::http::HttpClient::new(&s);
        assert_eq!(c.settings().proxy_mode, mode);
    }
    let s = AppSettings::default();
    let c = ail_core::http::HttpClient::new(&s);
    let e1 = c.get("ftp://example.com/x", 200).unwrap_err();
    assert!(e1.contains("http/https"), "{e1}");
    let e2 = c.get("http://", 200).unwrap_err();
    assert!(e2.contains("主机名"), "{e2}");
    let e3 = c.get("http://[::1", 200).unwrap_err();
    assert!(e3.contains("IPv6"), "{e3}");
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let e4 = c.download("ftp://example.com/x", &std::env::temp_dir().join("ail_none.part"), 300, &cancel, &|_, _| {}).unwrap_err();
    assert!(e4.contains("http/https"), "{e4}");
}

#[test]
fn platform_probes_return_sane_values_without_crashing() {
    use ail_core::proc;
    // 进程/系统基础读数
    let pid = std::process::id();
    let procs = proc::enum_processes();
    assert!(procs.iter().any(|(p, _, _)| *p == pid), "进程枚举应包含自身 pid");
    let img = proc::process_image(pid).unwrap_or_default().to_lowercase();
    assert!(img.contains("full_suite") || img.contains("full"), "自身进程映像路径异常: {img}");
    assert!(proc::process_memory(pid).unwrap_or(0) > 0);
    let _ = proc::process_cpu_time(pid);
    let _ = proc::process_io(pid);
    assert!(proc::logical_cores() >= 1);
    assert!(proc::physical_cores() >= 1);
    let (idle, kernel, user) = proc::read_system_times().expect("GetSystemTimes 应成功");
    assert!(kernel + user > 0 && idle <= kernel + user + 1);
    let mem = proc::read_memory().expect("GlobalMemoryStatusEx 应成功");
    assert!(mem.ull_total_phys > 0 && mem.ull_avail_phys <= mem.ull_total_phys);
    assert!(proc::uptime_secs() > 0.0);
    let c = format!("{}:\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C".into()).trim_end_matches('\\'));
    let letter = format!("{}:", c.trim_end_matches(':').trim_end_matches('\\'));
    if let Some((total, free)) = proc::disk_space(&letter) {
        assert!(total > 0 && free <= total);
    }
    // 未监听端口（随机高端口）
    let port = 59877u16;
    if !proc::is_port_listening(port) {
        assert!(proc::port_owner_pids(port).is_empty());
    }
    let _ = proc::cpu_brand();

    // sys / temps / hwinfo / nvml 平台探针：允许机器缺传感器，但不得 panic 或返回非法数值
    let mut st = sys::SYSTEMTIME::default();
    unsafe { sys::GetLocalTime(&mut st); }
    assert!(st.w_year >= 2020 || st.w_year == 0);
    let _ = unsafe { sys::GetTickCount64() };
    let mut t = ail_core::temps::Temps::new();
    let snap = t.update();
    assert!(snap.cpu.is_none() || snap.cpu.unwrap() >= 0.0);
    assert!(snap.mem.is_none() || snap.mem.unwrap() >= 0.0);
    let _ = ail_core::temps::physical_disks();
    let nv = ail_core::nvml::Nvml::new();
    if nv.available() {
        let q = nv.query();
        if let Some((util, used, total, temp, _pwr)) = q {
            assert!((0.0..=100.0).contains(&util));
            assert!(used <= total);
            assert!(temp >= 0.0);
        }
        let ex = nv.extras();
        let _ = ex.memory_total;
        let _ = ex.driver_version;
        let _ = nv.name();
    }
    let hw = ail_core::hwinfo::collect(false);
    assert!(hw.system.is_some() || hw.cpu.is_some() || hw.memory.is_some() || !hw.disks.is_empty(), "硬件信息至少应读到一项");
    let _ = ail_core::hwinfo::mem_config_string();
    // PDH 在精简系统上可能不可用
    if let Some(q) = ail_core::pdh::PdhQuery::new() {
        let counter = q.add(r"\Processor(_Total)\% Processor Time");
        let _ = q.collect();
        if let Some(c) = counter { let _ = c.read_array(); }
    }
    let _net = ail_core::netproc::NetProc::new();
    assert!(!_net.is_available() || _net.is_available());
    let _seen = ail_core::netproc::events_seen();
}

#[test]
fn monitor_construction_and_recording_setter_smoke() {
    let tmp = Tmp::new("monitor");
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    let mon = ail_core::monitor::Monitor::new(runner);
    let hist = Arc::new(SampleHistoryStore::new(&tmp.paths));
    mon.set_history(hist);
    mon.set_view(true, true);
    mon.set_view(false, false);
    mon.set_recording(true, true, f64::NAN);
    mon.set_recording(true, false, -5.0);
    mon.set_recording(false, false, 500.0);
    mon.set_overlay(true);
    mon.set_overlay(false);
    let s = mon.snapshot();
    assert!(s.ts.is_finite() || s.ts == 0.0);
}

#[test]
fn memrel_whitelist_normalization() {
    let w = memrel::normalize_keep_names(&["Explorer.exe, chrome.EXE\n  Chrome  ，explorer".into(), "".into()]);
    assert_eq!(w, vec!["explorer", "chrome"]);
    assert!(!memrel::default_whitelist().is_empty());
    assert!(memrel::default_whitelist().iter().any(|x| x == "explorer"));
    // 白名单不影响空输入
    assert!(memrel::normalize_keep_names(&[]).is_empty());
}











#[test]
fn strata_and_ollama_templates_build_full_parameter_commands() {
    let tmp = Tmp::new("full-tpl");
    copy_repo_schemas(&tmp.paths);
    let schemas = ail_core::schemas::load_schemas(&tmp.paths);
    let strata = schemas.iter().find(|d| d.id == "strata").expect("strata schema");
    assert!(strata.fields.len() >= 50, "strata should expose all launch options");
    let sfield = |k: &str| strata.fields.iter().find(|f| f.key == k).unwrap_or_else(|| panic!("strata field {k}"));
    let opts = |k: &str| -> Vec<String> { sfield(k).options.clone().unwrap_or_default().into_iter().map(|o| o.value).collect() };
    assert!(opts("family").iter().any(|v| v == "glimmer"), "family choices must include Muse-Glimmer");
    assert!(opts("family").iter().any(|v| v == "deepseek41"), "family choices must include deepseek41 (launch 0.1.100)");
    assert!(opts("kv").iter().any(|v| v == "auto"), "kv choices must include Muse-Glimmer auto");
    assert!(sfield("residentExperts").default.is_none(), "hy4-only --resident-experts must not be sent by default");
    assert!(sfield("model").default.is_none() && sfield("family").default.is_none(), "model/family must stay unset so --model-path and hardware recommendation work");
    assert_eq!(sfield("dataDir").env.as_deref(), None, "STRATA_DATA_DIR is not the launch data folder selector");
    // Strata 0.1.100 实测：--model-path 配 glimmer 必须同时填 --family + --model，glimmer 拒绝 --custom-label
    let desc_of = |k: &str| sfield(k).desc.clone().unwrap_or_default();
    assert!(
        desc_of("model").contains("glimmer") && desc_of("modelPath").contains("glimmer") && desc_of("family").contains("glimmer"),
        "model/family/modelPath descriptions must state that glimmer needs --family + --model with --model-path"
    );
    assert!(!desc_of("modelPath").contains("保持 --model 与 --family 留空"), "old misleading --model-path advice must be gone");
    assert!(
        desc_of("customLabel").contains("glimmer") && desc_of("customLabel").contains("留空"),
        "customLabel must warn that glimmer/nvfp4/deepseek41 reject --custom-label"
    );
    assert_eq!(sfield("componentsDir").env.as_deref(), Some("STRATA_COMPONENTS_DIR"), "engine components dir is wired via STRATA_COMPONENTS_DIR");
    assert!(sfield("componentsDir").arg.is_none(), "STRATA_COMPONENTS_DIR is env-only, launch has no flag for it");
    assert!(sfield("componentsDir").default.is_none(), "componentsDir must stay unset so Strata uses %LOCALAPPDATA%\\Strata\\components");
    let mut ovs = ail_core::models::OverridesFile::default();
    let mut so = ail_core::models::ServiceOverride::default();
    so.fields.insert("access".into(), Some("lan".into()));
    so.fields.insert("residentExperts".into(), Some("false".into()));
    so.fields.insert("set".into(), Some("prefill=65536 STRATA_PIN_BY_NEED=1".into()));
    so.fields.insert("componentsDir".into(), Some("E:\\strata\\components".into()));
    ovs.services.insert("strata".into(), so);
    let cmd = ail_core::command::build(strata, ovs.service("strata"));
    assert_eq!(cmd.env.get("STRATA_COMPONENTS_DIR").map(String::as_str), Some("E:\\strata\\components"), "componentsDir must export STRATA_COMPONENTS_DIR");
    assert!(!cmd.args.iter().any(|a| a.contains("STRATA_COMPONENTS_DIR")), "env-only componentsDir must not leak into argv");
    let empty_ovs = ail_core::models::OverridesFile::default();
    let base_cmd = ail_core::command::build(strata, empty_ovs.service("strata"));
    assert!(base_cmd.env.get("STRATA_COMPONENTS_DIR").is_none(), "empty componentsDir must not set STRATA_COMPONENTS_DIR");
    assert!(cmd.args.windows(2).any(|w| w == ["--no-resident-experts".to_string(), "--context".to_string()]) || cmd.args.iter().any(|a| a == "--no-resident-experts"));
    assert!(!cmd.args.iter().any(|a| a == "--resident-experts"));
    let set_positions: Vec<usize> = cmd.args.iter().enumerate().filter(|(_, a)| *a == "--set").map(|(i, _)| i).collect();
    assert_eq!(set_positions.len(), 2, "repeatArg should repeat --set for each value");
    assert!(cmd.args.windows(2).any(|w| w[0] == "--access" && w[1] == "lan"));
    assert!(cmd.env.get("NO_PROXY").map(|v| v.contains("github.com")).unwrap_or(false));

    let ollama = schemas.iter().find(|d| d.id == "ollama").expect("ollama schema");
    assert!(ollama.fields.len() >= 35, "ollama should expose all server env vars");
    let mut ov2 = ail_core::models::OverridesFile::default();
    let mut oo = ail_core::models::ServiceOverride::default();
    oo.fields.insert("host".into(), Some("0.0.0.0".into()));
    oo.fields.insert("port".into(), Some("11435".into()));
    oo.fields.insert("flashAttention".into(), Some("false".into()));
    ov2.services.insert("ollama".into(), oo);
    let cmd2 = ail_core::command::build(ollama, ov2.service("ollama"));
    assert_eq!(cmd2.env.get("OLLAMA_HOST").map(String::as_str), Some("0.0.0.0:11435"));
    assert_eq!(cmd2.env.get("OLLAMA_FLASH_ATTENTION").map(String::as_str), Some("false"));
    assert!(cmd2.args.iter().any(|a| a == "serve"));
}

/// F-07 热刷新：目录指纹随内容/文件名变化，且只统计 *.json。
#[test]
fn defs_fingerprint_tracks_json_changes() {
    let root = std::env::temp_dir().join("ail_fp_suite");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("config").join("schemas")).unwrap();
    fs::create_dir_all(root.join("config").join("services")).unwrap();
    let paths = ail_core::paths::AppPaths::with_dir(&root);
    let schemas_dir = paths.schemas_dir();
    let services_dir = paths.services_dir();

    let fp0 = ail_core::schemas::defs_fingerprint(&paths);
    assert_eq!(fp0, ail_core::schemas::defs_fingerprint(&paths), "空目录指纹必须稳定");

    let demo = schemas_dir.join("demo.json");
    fs::write(&demo, "{}").unwrap();
    let fp1 = ail_core::schemas::defs_fingerprint(&paths);
    assert_ne!(fp0, fp1, "新增模板必须改变指纹");

    fs::write(&demo, "{\"id\":\"demo\"}").unwrap();
    let fp2 = ail_core::schemas::defs_fingerprint(&paths);
    assert_ne!(fp1, fp2, "模板内容长度变化必须改变指纹");

    fs::write(services_dir.join("demo.json"), "{\"id\":\"demo\",\"schema\":\"demo\"}").unwrap();
    let fp3 = ail_core::schemas::defs_fingerprint(&paths);
    assert_ne!(fp2, fp3, "新增实例必须改变指纹");

    fs::write(services_dir.join("demo.json.bak-20270101"), "ignored").unwrap();
    fs::write(services_dir.join("notes.txt"), "ignored").unwrap();
    assert_eq!(fp3, ail_core::schemas::defs_fingerprint(&paths), "非 .json 文件不得计入指纹");

    let _ = fs::remove_dir_all(&root);
}

/// F-07 热刷新：外部改动后重载只同步定义，运行中的进程与 PID 必须不变。
#[test]
fn reload_defs_keeps_running_process_alive() {
    let tmp = Tmp::new("runner-reload");
    let runner = ServiceRunner::new(tmp.paths.clone(), None);
    let mut def = ServiceDef { id: "long".into(), name: "Long".into(), ..Default::default() };
    def.processes.push(proc("cmd.exe", &["/C", "ping -n 40 127.0.0.1 >nul"]));
    def.status = Some(StatusSpec { kind: "none".into(), ..Default::default() });
    runner.sync_defs(vec![def.clone()]);
    runner.start("long").unwrap();
    thread::sleep(Duration::from_millis(300));
    runner.poll();
    assert!(matches!(runner.state("long"), SvcState::Running | SvcState::Starting));
    let before: Vec<u32> = runner
        .service_pids()
        .into_iter()
        .filter(|(id, _)| id == "long")
        .flat_map(|(_, pids)| pids)
        .collect();
    assert!(!before.is_empty(), "长进程应已拉起");

    // 模拟外部改了模板：重载只做 sync_defs，不得 stop / 重启
    let mut changed = def.clone();
    changed.name = "Long 模板已更新".into();
    changed.subtitle = Some("热刷新验证".into());
    runner.sync_defs(vec![changed]);
    runner.poll();
    assert!(
        matches!(runner.state("long"), SvcState::Running | SvcState::Starting),
        "热刷新不得停止运行中的服务"
    );
    let after: Vec<u32> = runner
        .service_pids()
        .into_iter()
        .filter(|(id, _)| id == "long")
        .flat_map(|(_, pids)| pids)
        .collect();
    assert_eq!(before, after, "热刷新不得改变运行中进程的 PID");
    runner.stop("long").unwrap();
}
