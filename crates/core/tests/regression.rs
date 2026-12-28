// AILancher 核心逻辑离线回归测试（不碰注册表/自启/真实服务/外网）。

use std::collections::BTreeMap;

use ail_core::command;
use ail_core::config::sanitize_json;
use ail_core::models::{AppSettings, ConfigFileSpec, FieldSpec, OptionSpec, ProcSpec, ServiceDef, ServiceOverride};
use ail_core::paths::AppPaths;
use ail_core::{svcgen};

fn f(key: &str, kind: &str, arg: Option<&str>, env: Option<&str>, default: Option<&str>) -> FieldSpec {
    FieldSpec {
        key: key.into(),
        label: key.into(),
        kind: kind.into(),
        arg: arg.map(|s| s.into()),
        env: env.map(|s| s.into()),
        default: default.map(|s| s.into()),
        ..Default::default()
    }
}

fn base_def() -> ServiceDef {
    ServiceDef {
        id: "demo".into(),
        name: "Demo".into(),
        icon: String::new(),
        processes: vec![ProcSpec {
            exe: "C:/Program Files/Demo/demo.exe".into(),
            args: vec!["serve".into()],
            ..Default::default()
        }],
        fields: vec![
            f("port", "number", Some("--port"), Some("PORT;DEMO_PORT"), Some("3000")),
            f("host", "text", Some("--bind"), None, Some("127.0.0.1")),
            f("sep", "text", Some("--sep"), None, Some("eq")),
            f("verbose", "bool", Some("--verbose"), None, Some("false")),
            f("flag", "bool", Some("--no-tls"), None, Some("true")),
            f("multi", "text", Some("--allow"), None, Some("a, b c")),
            f("model", "path", Some("{model}"), None, Some("%DEMO_MODEL%\\m.gguf")),
            f("secret", "password", None, Some("API_KEY"), Some("abc")),
        ],
        ..Default::default()
    }
}

#[test]
fn command_defaults_and_placeholders() {
    let def = base_def();
    let mut def = def;
    def.fields[6].default = Some("C:/models/m.gguf".into());
    def.processes[0].args.push("{model}".into());
    def.fields[7].sep = Some("=".into());
    let cmd = command::build(&def, None);
    assert_eq!(cmd.exe, "C:/Program Files/Demo/demo.exe");
    assert!(cmd.args.contains(&"3000".to_string()));
    assert!(cmd.args.contains(&"--port".to_string()));
    assert_eq!(cmd.env.get("PORT").map(String::as_str), Some("3000"));
    assert_eq!(cmd.env.get("DEMO_PORT").map(String::as_str), Some("3000"));
    assert_eq!(cmd.env.get("API_KEY").map(String::as_str), Some("abc"));
    // bool 默认 false 不产出非 flag_only 参数？false 也是合法值，验证 flag_only 开关行为
    assert!(cmd.args.contains(&"--verbose".to_string()));
    // invert 测试放在下面单独用例
    assert!(cmd.args.iter().any(|a| a == "C:/models/m.gguf"));
    assert!(!cmd.args.contains(&"{model}".to_string()));
}

#[test]
fn command_override_bool_invert_flag_and_multi() {
    let mut def = base_def();
    def.fields[3].flag_only = true;
    def.fields[3].default = Some("true".into());
    def.fields[4].invert = true;
    def.fields[4].flag_only = true;
    def.fields[5].multi = true;
    let mut ov = ServiceOverride::default();
    ov.fields.insert("host".into(), Some("0.0.0.0".into()));
    ov.fields.insert("sep".into(), Some("hello world".into()));
    ov.extra_args = vec!["--extra".into(), "1".into()];
    ov.extra_env.insert("EXTRA_ENV".into(), "yes".into());
    let cmd = command::build(&def, Some(&ov));
    assert!(cmd.args.contains(&"--verbose".to_string()));
    // invert: value=true -> enabled=false -> flag_only=true 的 false 不追加参数名
    assert!(!cmd.args.contains(&"--no-tls".to_string()));
    assert!(cmd.args.contains(&"0.0.0.0".to_string()));
    assert!(cmd.display().contains("\"hello world\""));
    assert!(cmd.args.contains(&"--extra".to_string()));
    assert_eq!(cmd.env.get("EXTRA_ENV").map(String::as_str), Some("yes"));
    // multi 拆分：a, b c -> a, b, c
    let pos = cmd.args.iter().position(|a| a == "--allow").unwrap();
    assert_eq!(&cmd.args[pos + 1..pos + 4], &["a", "b", "c"]);
    assert!(cmd.args.contains(&"--no-tls".to_string()) == false);
}

#[test]
fn command_env_split_and_invert_non_flag() {
    let mut def = base_def();
    let mut ov = ServiceOverride::default();
    ov.fields.insert("verbose".into(), Some("true".into()));
    let cmd = command::build(&def, Some(&ov));
    assert!(cmd.args.windows(2).any(|w| w[0] == "--verbose" && w[1] == "true"));

    // sep "=" 形式
    def.fields[1].sep = Some("=".into());
    let cmd2 = command::build(&def, None);
    assert!(cmd2.args.contains(&"--bind=127.0.0.1".to_string()));
}

#[test]
fn sanitize_json_strips_comments_not_urls() {
    let src = r#"
    {
      // 顶部注释
      "url": "https://example.com/a//b", /* 块注释 */
      "path": "C:\\test\\file",
      "arr": [1, 2, 3,],
      "obj": { "a": 1, },
    }
    "#;
    let out = sanitize_json(src);
    let v: serde_json::Value = serde_json::from_str(&out).expect("sanitize_json should yield valid JSON");
    assert_eq!(v["url"].as_str().unwrap(), "https://example.com/a//b");
    assert_eq!(v["arr"][2].as_i64(), Some(3));
    assert_eq!(v["obj"]["a"].as_i64(), Some(1));
}

#[test]
fn slug_and_unique_id() {
    let paths = AppPaths::with_dir(std::env::temp_dir().join("ail-test-nonexistent-dir-99"));
    assert_eq!(svcgen::slug("My Cool App!! 2026"), "my-cool-app-2026");
    assert_eq!(svcgen::slug("  --Weird__Name-- "), "weird-name");
    assert_eq!(svcgen::slug("!!!"), "service");
    let mut existing = vec![ServiceDef::default()];
    existing[0].id = "demo".into();
    assert_eq!(svcgen::suggest_unique_id("Demo", &existing, &paths), "demo-2");
    assert_eq!(svcgen::suggest_unique_id("Demo", &existing, &paths).len(), 6);
    assert_eq!(svcgen::readable_name("my-cool_app"), "My Cool App");
}

#[test]
fn merged_config_files_appends_new_keys_and_dedups() {
    let mut def = ServiceDef::default();
    def.config_files = Some(vec![ConfigFileSpec { key: "main".into(), label: "主配置".into(), path: "a.json".into(), ..Default::default() }]);
    let mut ov = ServiceOverride::default();
    ov.extra_config_files = Some(vec![
        ConfigFileSpec { key: "extra".into(), label: "附加配置".into(), path: "b.json".into(), ..Default::default() },
        ConfigFileSpec { key: "MAIN".into(), label: "同键冲突".into(), path: "c.json".into(), ..Default::default() },
    ]);
    let m = svcgen::merged_config_files(&def, Some(&ov));
    let keys: Vec<&str> = m.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&"main") && keys.contains(&"extra"));
    let main_c = m.iter().find(|c| c.key == "main").unwrap();
    assert_eq!(main_c.label, "主配置");
}

#[test]
fn select_options_deserialize_camel_case() {
    let j = r#"{"key":"mode","label":"模式","type":"select","options":[{"value":"a","label":"A"}]}"#;
    let f: FieldSpec = serde_json::from_str(j).unwrap();
    assert_eq!(f.kind, "select");
    let opts: Vec<OptionSpec> = f.options.unwrap();
    assert_eq!(opts[0].value, "a");
    let _: BTreeMap<String, String> = BTreeMap::new();
}

#[test]
fn traffic_overlay_defaults_true_and_explicit_false() {
    use ail_core::models::AppSettings;
    let s: AppSettings = serde_json::from_str("{}").unwrap();
    assert!(s.traffic_overlay, "serde default must enable traffic overlay");
    let s: AppSettings = serde_json::from_str(r#"{"trafficOverlay":false}"#).unwrap();
    assert!(!s.traffic_overlay);
    let s: AppSettings = serde_json::from_str(r#"{"trafficOverlay":true,"trafficX":1500.5,"trafficY":88.0}"#).unwrap();
    assert!(s.traffic_overlay);
    assert_eq!(s.traffic_x, Some(1500.5));
    assert_eq!(s.traffic_y, Some(88.0));

    let dir = std::env::temp_dir().join(format!("ail-test-overlay-{}", std::process::id()));
    let paths = AppPaths::with_dir(&dir);
    paths.ensure_dirs().unwrap();
    std::fs::create_dir_all(paths.data_dir()).unwrap();
    let store = ail_core::config::ConfigStore::new(paths.clone());
    // 旧版 settings.json 不含 trafficOverlay -> 默认开启
    std::fs::write(paths.settings_file(), r#"{"theme":"dark","minimizeToTray":true}"#).unwrap();
    assert!(store.load_settings().traffic_overlay);
    // 用户显式关闭 -> 保持关闭
    std::fs::write(paths.settings_file(), r#"{"theme":"dark","trafficOverlay":false}"#).unwrap();
    assert!(!store.load_settings().traffic_overlay);
    // 默认开启 -> 保存后写回 camelCase 键
    let mut s = store.load_settings();
    s.traffic_overlay = true;
    store.save_settings(&s).unwrap();
    let raw = std::fs::read_to_string(paths.settings_file()).unwrap();
    assert!(raw.contains("\"trafficOverlay\": true"), "saved json keys: {raw}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn traffic_theme_huorong_roundtrip_and_default() {
    let mut s = ail_core::models::AppSettings::default();
    assert_eq!(s.traffic_theme, "default");
    s.traffic_theme = "huorong".to_string();
    let j = serde_json::to_string(&s).unwrap();
    assert!(j.contains("\"trafficTheme\":\"huorong\""));
    let back: ail_core::models::AppSettings = serde_json::from_str(&j).unwrap();
    assert_eq!(back.traffic_theme, "huorong");
    // 缺字段反序列化兜底（serde default）
    let legacy = serde_json::from_str::<ail_core::models::AppSettings>("{\"theme\":\"dark\"}").unwrap();
    assert_eq!(legacy.traffic_theme, "default");
}

#[test]
fn huorong_format_and_traffic_custom_validation() {
    use ail_core::models::{format_huorong_rate, TrafficCustom};
    // 0 B/s -> 0.0 KB/s; 2.3 KB/s; 0.6 KB/s; 118 KB/s 整数; 2.9 MB/s
    assert_eq!(format_huorong_rate(0.0), "0.0 KB/s");
    assert_eq!(format_huorong_rate(2.3 * 1024.0), "2.3 KB/s");
    assert_eq!(format_huorong_rate(0.6 * 1024.0), "0.6 KB/s");
    assert_eq!(format_huorong_rate(118.4 * 1024.0), "118 KB/s");
    assert_eq!(format_huorong_rate(2.94 * 1024.0 * 1024.0), "2.9 MB/s");

    let mut c = TrafficCustom {
        bg: "  #a1b2c3 ".into(),
        up: "not-a-color".into(),
        opacity: 5,
        font_size: 99.0,
        radius: -3.0,
        width: 10.0,
        height: 9999.0,
        layout: "weird".into(),
        ..TrafficCustom::default()
    };
    c = c.sanitized();
    assert_eq!(c.bg, "#A1B2C3");
    assert_eq!(c.up, "#F2A93B");
    assert_eq!(c.opacity, 30);
    assert_eq!(c.font_size, 22.0);
    assert_eq!(c.radius, 0.0);
    assert_eq!(c.width, 96.0);
    assert_eq!(c.height, 180.0);
    assert_eq!(c.layout, "minimal");

    let s = AppSettings {
        traffic_theme: "custom".into(),
        traffic_custom: TrafficCustom {
            layout: "card".into(),
            bg: "#102030".into(),
            opacity: 78,
            width: 170.0,
            height: 72.0,
            show_bars: true,
            ..TrafficCustom::default()
        },
        ..AppSettings::default()
    };
    let j = serde_json::to_string(&s).unwrap();
    assert!(j.contains("\"trafficCustom\":{"), "custom json: {}", j);
    let back: AppSettings = serde_json::from_str(&j).unwrap();
    assert_eq!(back.traffic_theme, "custom");
    assert_eq!(back.traffic_custom.layout, "card");
    assert_eq!(back.traffic_custom.width, 170.0);
    assert!(back.traffic_custom.show_bars);
    assert!(back.traffic_custom.sanitized().bg.eq("#102030"));
}
