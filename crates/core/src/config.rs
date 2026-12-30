//! 服务定义扫描、用户覆盖与全局设置的读写（对应现役 `ConfigStore.cs`）。
//!
//! 兼容点：
//! - 服务定义目录里每个文件可以是「单个服务对象」「`{"services":[...]}`」或「服务数组」；
//! - 允许 JSON 注释与尾随逗号（现役用 `JsonCommentHandling.Skip` + `AllowTrailingCommas`）；
//! - 同一 id 出现多次时后面的文件覆盖前面的，顺序按 `order` 升序、再按名称；
//! - 旧版 `settings.json` 缺 `minimizeToTray` 时补默认值 true；`logRetentionDays` 夹在 1..=3650。

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::models::{AppSettings, OverridesFile, ReleaseNotesFile, ServiceDef, ServicesFile};
use crate::paths::AppPaths;

#[derive(Clone)]
pub struct ConfigStore {
    paths: AppPaths,
}

impl ConfigStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// 扫描 `config/services/*.json`；目录为空时回退到旧版 `config/services.json`。
    pub fn load_services(&self) -> Vec<ServiceDef> {
        let dir = self.paths.services_dir();
        if let Err(e) = fs::create_dir_all(&dir) {
            self.log_error(None, &e.to_string());
        }

        let mut files: Vec<_> = fs::read_dir(&dir)
            .ok()
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension()
                            .map(|x| x.eq_ignore_ascii_case("json"))
                            .unwrap_or(false)
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort_by_key(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });

        // 键为小写 id，值为 (定义, 首次出现序号)
        let mut by_id: BTreeMap<String, (ServiceDef, usize)> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        let schemas = crate::schemas::load_schemas(&self.paths);

        for file in files {
            for mut def in self.parse_service_file(&file) {
                if def.id.trim().is_empty() {
                    def.id = file
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                }
                // 实例引用模板时合并：模板提供默认值与字段定义，实例覆盖本机路径/参数。
                if let Some(sid) = def.schema.clone() {
                    let sid = sid.trim();
                    if let Some(schema) = schemas.iter().find(|s| s.id.eq_ignore_ascii_case(sid)) {
                        def = crate::schemas::merge_schema_instance(schema, &def);
                    } else {
                        // 首次启动或模板同步尚未完成：保留实例并标记模板缺失，
                        // UI 必须显示「模板加载中」而不是空白参数/更新区。
                        def.schema_missing = true;
                        self.log_error(Some(&file), &crate::tf!("实例引用的模板不存在：{sid}"));
                    }
                }
                let key = def.id.to_lowercase();
                match by_id.get_mut(&key) {
                    Some(slot) => slot.0 = def,
                    None => {
                        by_id.insert(key.clone(), (def, order.len()));
                        order.push(key);
                    }
                }
            }
        }

        let mut defs: Vec<ServiceDef> = order
            .iter()
            .filter_map(|k| by_id.get(k).map(|v| v.0.clone()))
            .collect();

        if defs.is_empty() {
            if let Some(legacy) = self.read_json::<ServicesFile>(&self.paths.services_file()) {
                defs = legacy.services;
            }
        }

        defs.sort_by(|a, b| {
            a.order
                .partial_cmp(&b.order)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.merge_extra_config_files(&mut defs);
        // 统一 Web 门面：计算只读网页地址，并让状态端口跟随端口字段。
        let ovs = self.load_overrides();
        for def in defs.iter_mut() {
            let ov = ovs.service(&def.id);
            crate::web::sync_def(def, ov);
        }
        defs
    }

    fn parse_service_file(&self, file: &Path) -> Vec<ServiceDef> {
        let mut list = Vec::new();
        let text = match fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) => {
                self.log_error(Some(file), &e.to_string());
                return list;
            }
        };
        if text.trim().is_empty() {
            return list;
        }
        let clean = sanitize_json(&text);
        let root: serde_json::Value = match serde_json::from_str(&clean) {
            Ok(v) => v,
            Err(e) => {
                self.log_error(Some(file), &e.to_string());
                return list;
            }
        };
        let parse_one = |v: &serde_json::Value| -> Option<ServiceDef> {
            serde_json::from_value(v.clone()).ok()
        };
        match &root {
            serde_json::Value::Object(map) => {
                if let Some(serde_json::Value::Array(arr)) = map.get("services") {
                    for el in arr {
                        if let Some(d) = parse_one(el) {
                            list.push(d);
                        }
                    }
                } else if let Some(d) = parse_one(&root) {
                    list.push(d);
                }
            }
            serde_json::Value::Array(arr) => {
                for el in arr {
                    if let Some(d) = parse_one(el) {
                        list.push(d);
                    }
                }
            }
            _ => {}
        }
        list
    }

    /// 把 overrides 里用户自建的配置文件合并进服务定义。
    fn merge_extra_config_files(&self, defs: &mut [ServiceDef]) {
        let ovs = self.load_overrides();
        for def in defs.iter_mut() {
            let Some(ov) = ovs.service(&def.id) else {
                continue;
            };
            // 先应用用户删除列表（模板预置配置也可删，统一走同一套逻辑）。
            if let Some(files) = def.config_files.as_mut() {
                if !ov.deleted_config_files.is_empty() {
                    files.retain(|f| {
                        !ov.deleted_config_files
                            .iter()
                            .any(|k| k.eq_ignore_ascii_case(&f.key))
                    });
                }
            }
            let Some(extra) = &ov.extra_config_files else {
                continue;
            };
            if extra.is_empty() {
                continue;
            }
            let files = def.config_files.get_or_insert_with(Vec::new);
            for cf in extra {
                if cf.key.trim().is_empty() {
                    continue;
                }
                if ov
                    .deleted_config_files
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&cf.key))
                {
                    continue;
                }
                if files
                    .iter()
                    .any(|x| x.key.eq_ignore_ascii_case(&cf.key))
                {
                    continue;
                }
                files.push(cf.clone());
            }
        }
    }

    pub fn load_release_notes(&self) -> ReleaseNotesFile {
        // 优先读取 exe 旁的 config/release-notes.json；文件缺失（例如把 exe 单独拷出来运行）时
        // 回退到编译期内置的同一份更新记录，保证「更新日志」不为空。
        const EMBEDDED_RELEASE_NOTES: &str = include_str!("../../../config/release-notes.json");
        self.read_json(&self.paths.release_notes_file())
            .or_else(|| {
                let clean = sanitize_json(EMBEDDED_RELEASE_NOTES);
                serde_json::from_str::<ReleaseNotesFile>(&clean).ok()
            })
            .unwrap_or_default()
    }

    pub fn load_overrides(&self) -> OverridesFile {
        self.read_json(&self.paths.overrides_file())
            .unwrap_or_default()
    }

    pub fn save_overrides(&self, data: &OverridesFile) -> io::Result<()> {
        self.write_json(&self.paths.overrides_file(), data)
    }

    pub fn load_settings(&self) -> AppSettings {
        let mirrors = crate::mirror::load_config(&self.paths);
        let path = self.paths.settings_file();
        let raw = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                let mut s = AppSettings::default();
                s.github_mirrors = mirrors;
                return s;
            }
        };
        let clean = sanitize_json(&raw);
        let mut s: AppSettings = match serde_json::from_str(&clean) {
            Ok(s) => s,
            Err(_) => {
                let mut s = AppSettings::default();
                s.github_mirrors = mirrors;
                return s;
            }
        };
        s.github_mirrors = mirrors;
        // 旧版 settings.json 没写 minimizeToTray：补默认值 true。
        if !raw.to_lowercase().contains("minimizetotray") {
            s.minimize_to_tray = true;
        }
        // 旧版 settings.json 没写 trafficOverlay（流量悬浮窗）：默认开启。
        if !raw.to_lowercase().contains("trafficoverlay") {
            s.traffic_overlay = true;
        }
        // 悬浮窗主题（布局样式）：旧配置默认 default，非法值兜底为 default。
        if !raw.to_lowercase().contains("traffictheme") {
            s.traffic_theme = "default".to_string();
        }
        if s.traffic_theme != "default" && s.traffic_theme != "huorong" && s.traffic_theme != "custom" {
            s.traffic_theme = "default".to_string();
        }
        s.traffic_custom = s.traffic_custom.sanitized();
        if !s.sample_history_threshold.is_finite() {
            s.sample_history_threshold = 90.0;
        } else {
            // 与 should_record / Monitor::set_recording 的 1–100% 有效区间保持一致，避免界面显示 0 实际按 1 生效。
            s.sample_history_threshold = s.sample_history_threshold.clamp(1.0, 100.0);
        }
        if s.log_retention_days <= 0 {
            s.log_retention_days = 30;
        }
        if s.log_retention_days > 3650 {
            s.log_retention_days = 3650;
        }
        s.language = crate::i18n::normalize_lang(&s.language).to_string();
        s
    }

    pub fn save_settings(&self, s: &AppSettings) -> io::Result<()> {
        self.write_json(&self.paths.settings_file(), s)
    }

    fn read_json<T: DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let text = fs::read_to_string(path).ok()?;
        let clean = sanitize_json(&text);
        match serde_json::from_str(&clean) {
            Ok(v) => Some(v),
            Err(e) => {
                self.log_error(Some(path), &e.to_string());
                None
            }
        }
    }

    fn write_json<T: Serialize>(&self, path: &Path, value: &T) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(value)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text.as_bytes())?;
        if fs::rename(&tmp, path).is_err() {
            // Windows 上目标被短暂占用等场景：退回到覆盖写，最后清理临时文件。
            let fallback = fs::write(path, text.as_bytes());
            let _ = fs::remove_file(&tmp);
            fallback?;
        }
        Ok(())
    }

    fn log_error(&self, file: Option<&Path>, msg: &str) {
        let dir = self.paths.log_dir();
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let name = file
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let line = format!("[{}] {} {}\n", now_stamp(), name, msg);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("config-error.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// 本地时间戳 `yyyy-MM-dd HH:mm:ss`。
pub fn now_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

/// 去掉 JSON 里的 `//`、`/* */` 注释与尾随逗号（字符串字面量内的内容不动）。
pub fn sanitize_json(src: &str) -> String {
    // 去掉 Notepad 等编辑器可能写入的 UTF-8 BOM，否则 serde_json 会报语法错误。
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(c);
        i += 1;
    }

    // 清理尾随逗号：必须跳过字符串字面量，否则 `"a,}"` 这类值会被误删逗号。
    let mut res: Vec<char> = Vec::with_capacity(out.len());
    let mut j = 0;
    let mut in_str = false;
    let mut esc = false;
    while j < out.len() {
        let c = out[j];
        if in_str {
            res.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            res.push(c);
            j += 1;
            continue;
        }
        if c == ',' {
            let mut k = j + 1;
            while k < out.len() && out[k].is_whitespace() {
                k += 1;
            }
            if k < out.len() && (out[k] == '}' || out[k] == ']') {
                j += 1;
                continue;
            }
        }
        res.push(c);
        j += 1;
    }
    res.into_iter().collect()
}
