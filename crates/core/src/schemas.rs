//! 服务模板（Schema）与用户服务实例的分离。
//!
//! - 模板保存在 `config/schemas/<id>.json`：存放可复用的蓝图与默认值（名称、图标、仓库、字段定义、默认启动参数、
//!   状态检测、更新源元数据等）。模板不随程序内嵌，由 `templates` 模块在首次启动时从 GitHub 拉取，之后可刷新。
//! - 服务实例保存在 `config/services/<id>.json`：只存「这个用户 / 这台机器」的属性（安装路径、可执行文件、
//!   配置文件路径、更新目标目录、排序等），通过 `"schema": "<模板id>"` 引用模板。
//! - 加载时把模板默认值与实例覆盖合并为运行期 `ServiceDef`；用户参数值仍保存在 `data/overrides.json`。
//! - 没有任何实例文件时，模板不会出现在侧边栏——新用户需要先「新增服务 → 选模板 → 配置参数」。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use regex::Regex;

use crate::models::{
    ConfigFileSpec, FieldSpec, OptionSpec, ProcSpec, ServiceDef, StatusSpec, UpdateSpec,
};
use crate::paths::AppPaths;

/// 官方随仓库维护的模板 ID（`config/schemas/index.json` 的本地兜底副本）。
/// 官方模板由模板同步覆盖更新，禁止用户在本地编辑；自定义模板不在列表内。
pub const OFFICIAL_SCHEMA_IDS: &[&str] = &[
    "alma", "basalt", "webui", "newapi", "pansou", "tunnel", "libretv",
    "easytier", "strata", "ollama", "orca", "deepseek-harness", "comfyui", "swarmui",
];

pub fn is_official_schema_id(id: &str) -> bool {
    let key = id.trim().to_lowercase();
    OFFICIAL_SCHEMA_IDS.iter().any(|x| *x == key)
}

fn sanitize_file_text(text: &str) -> String {
    crate::config::sanitize_json(text)
}

pub(crate) fn parse_schema_text(text: &str) -> Option<ServiceDef> {
    let clean = sanitize_file_text(text);
    let mut def: ServiceDef = serde_json::from_str(&clean).ok()?;
    def.schema = None;
    if def.id.trim().is_empty() {
        return None;
    }
    Some(def)
}

/// 读取 `config/schemas/*.json`，按 order、名称排序。
/// 模板不再随程序/压缩包内置，首次启动由 `templates::sync_from_github` 拉取到本地。
pub fn load_schemas(paths: &AppPaths) -> Vec<ServiceDef> {
    let dir = paths.schemas_dir();
    let mut by_id: BTreeMap<String, ServiceDef> = BTreeMap::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("json")).unwrap_or(false) {
                if let Ok(text) = fs::read_to_string(&p) {
                    if let Some(d) = parse_schema_text(&text) {
                        by_id.insert(d.id.to_lowercase(), d);
                    }
                }
            }
        }
    }
    let mut list: Vec<ServiceDef> = by_id.into_values().collect();
    sort_schemas(&mut list);
    list
}

fn sort_schemas(list: &mut Vec<ServiceDef>) {
    list.sort_by(|a, b| {
        let ao = if a.order > 0.0 { a.order } else { 9999.0 };
        let bo = if b.order > 0.0 { b.order } else { 9999.0 };
        ao.partial_cmp(&bo)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}
pub fn load_schema(paths: &AppPaths, id: &str) -> Option<ServiceDef> {
    load_schemas(paths)
        .into_iter()
        .find(|s| s.id.eq_ignore_ascii_case(id.trim()))
}

pub fn schema_exists(paths: &AppPaths, id: &str) -> bool {
    load_schema(paths, id).is_some()
}

/// 服务模板（schema）与实例合并成运行期有效定义。
pub fn merge_schema_instance(schema: &ServiceDef, inst: &ServiceDef) -> ServiceDef {
    let mut out = schema.clone();
    out.schema = inst.schema.clone().or(Some(schema.id.clone()));
    out.schema_missing = false;

    if !inst.id.trim().is_empty() {
        out.id = inst.id.clone();
    }
    if !inst.name.trim().is_empty() {
        out.name = inst.name.clone();
    }
    if let Some(v) = inst.subtitle.as_ref().filter(|s| !s.trim().is_empty()) {
        out.subtitle = Some(v.clone());
    }
    if !inst.icon.trim().is_empty() {
        out.icon = inst.icon.clone();
    }
    if let Some(v) = &inst.accent {
        out.accent = Some(v.clone());
    }
    if let Some(v) = &inst.accent_mode {
        out.accent_mode = Some(v.clone());
    }
    if let Some(v) = &inst.logo_url {
        out.logo_url = Some(v.clone());
    }
    if let Some(v) = inst.cwd.as_ref().filter(|s| !s.trim().is_empty()) {
        out.cwd = Some(v.clone());
    }
    if let Some(v) = inst.web.as_ref().filter(|s| !s.trim().is_empty()) {
        out.web = Some(v.clone());
    }
    if let Some(v) = inst.notes.as_ref().filter(|s| !s.trim().is_empty()) {
        out.notes = Some(v.clone());
    }
    if inst.order > 0.0 {
        out.order = inst.order;
    }

    // 进程：实例提供 exe/cwd/env，模板提供 args（实例显式写 args 时覆盖）；
    // 实例没有填 exe 的项回退到模板默认值。
    if !inst.processes.is_empty() {
        let mut ps: Vec<ProcSpec> = Vec::new();
        for (i, mut ip) in inst.processes.clone().into_iter().enumerate() {
            if let Some(sp) = schema.processes.get(i) {
                if ip.exe.trim().is_empty() {
                    ip.exe = sp.exe.clone();
                }
                if ip.args.is_empty() {
                    ip.args = sp.args.clone();
                }
                if ip.env.is_empty() {
                    ip.env = sp.env.clone();
                }
                if ip.cwd.is_none() {
                    ip.cwd = sp.cwd.clone();
                }
            }
            ps.push(ip);
        }
        for sp in schema.processes.iter().skip(ps.len()) {
            ps.push(sp.clone());
        }
        out.processes = ps;
    }

    if let Some(si) = &inst.status {
        let mut base = out.status.clone().unwrap_or_default();
        if !si.kind.trim().is_empty() {
            base.kind = si.kind.clone();
        }
        if si.port > 0 {
            base.port = si.port;
        }
        if let Some(v) = si.process_name.as_ref().filter(|s| !s.trim().is_empty()) {
            base.process_name = Some(v.clone());
        }
        if let Some(v) = si.cmd_match.as_ref().filter(|s| !s.trim().is_empty()) {
            base.cmd_match = Some(v.clone());
        }
        out.status = Some(base);
    }

    // 字段：模板定义为主；实例里若也声明了同名字段则替换，额外字段追加。
    if !inst.fields.is_empty() {
        let mut fields = out.fields.clone();
        for f in &inst.fields {
            if let Some(pos) = fields.iter().position(|x| x.key.eq_ignore_ascii_case(&f.key)) {
                fields[pos] = f.clone();
            } else {
                fields.push(f.clone());
            }
        }
        out.fields = fields;
    }

    // 配置文件：模板项 + 实例按 key 覆盖/追加。
    if let Some(icf) = &inst.config_files {
        let mut files = out.config_files.clone().unwrap_or_default();
        for cf in icf {
            if let Some(pos) = files.iter().position(|x| x.key.eq_ignore_ascii_case(&cf.key)) {
                files[pos] = cf.clone();
            } else {
                files.push(cf.clone());
            }
        }
        if !files.is_empty() {
            out.config_files = Some(files);
        }
    }

    out.update = merge_update(out.update.clone(), inst.update.clone());
    out
}

fn merge_update(base: Option<UpdateSpec>, over: Option<UpdateSpec>) -> Option<UpdateSpec> {
    match (base, over) {
        (None, None) => None,
        (Some(b), None) => Some(b),
        (None, Some(o)) => Some(o),
        (Some(mut b), Some(o)) => {
            if !o.kind.trim().is_empty() && !o.kind.eq_ignore_ascii_case("none") {
                b.kind = o.kind;
            }
            if o.repo.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.repo = o.repo;
            }
            if o.feed_url.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.feed_url = o.feed_url;
            }
            if o.package.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.package = o.package;
            }
            if o.prerelease {
                b.prerelease = true;
            }
            if o.tag_regex.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.tag_regex = o.tag_regex;
            }
            if o.note.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.note = o.note;
            }
            if !o.current_type.trim().is_empty() && o.current_type != "exe" {
                b.current_type = o.current_type;
            }
            if o.current_path.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.current_path = o.current_path;
            }
            if o.current_args.as_ref().map(|v| !v.is_empty()).unwrap_or(false) {
                b.current_args = o.current_args;
            }
            if o.current_regex.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.current_regex = o.current_regex;
            }
            if o.current_property.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.current_property = o.current_property;
            }
            if o.current_name.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.current_name = o.current_name;
            }
            if o.current_version.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.current_version = o.current_version;
            }
            if o.install_type.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.install_type = o.install_type;
            }
            if o.asset_regex.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.asset_regex = o.asset_regex;
            }
            if o.to_path.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.to_path = o.to_path;
            }
            if o.to_dir.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.to_dir = o.to_dir;
            }
            if o.zip_strip_root {
                b.zip_strip_root = true;
            }
            if o.command_exe.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                b.command_exe = o.command_exe;
            }
            if o.command_args.as_ref().map(|v| !v.is_empty()).unwrap_or(false) {
                b.command_args = o.command_args;
            }
            b.stop_before = b.stop_before || o.stop_before;
            Some(b)
        }
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).or_else(|_| -> Result<(), std::io::Error> {
        fs::copy(&tmp, path).map(|_| ())?;
        let _ = fs::remove_file(&tmp);
        Ok(())
    }).map_err(|e| e.to_string())
}

pub fn save_schema_definition(def: &ServiceDef, paths: &AppPaths) -> Result<(), String> {
    let id = def.id.trim().to_lowercase();
    if Regex::new(r"^[a-z0-9][a-z0-9_-]{0,47}$").unwrap().is_match(&id) {
        // 通过下面校验
    } else {
        return Err(crate::i18n::tr("模板 id 只能使用小写字母、数字、- 和 _，以字母或数字开头，最多 48 个字符").into());
    }
    if is_official_schema_id(&id) {
        return Err(crate::i18n::tr("官方模板受保护，不能编辑或覆盖；请编辑当前服务的参数，或新建自定义模板").into());
    }
    let dir = paths.schemas_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut schema = def.clone();
    schema.schema = None;
    let json = serde_json::to_string_pretty(&schema).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(format!("{}.json", schema.id)), &json)
}

/// 规范化模板后再保存。模板与实例不同：可执行文件 / 工作目录允许留空（留给用户实例填写），
/// 但字段名、图标、状态检测、仓库地址、颜色等会做与实例一致的清洗。
pub fn normalize_schema_for_save(def: &mut ServiceDef, existing: &[ServiceDef]) -> Vec<String> {
    let mut warnings = Vec::new();
    def.id = def.id.trim().to_lowercase();
    def.name = def.name.trim().to_string();
    def.template_minor = Some({
        let m = def.template_minor.as_deref().unwrap_or("").trim().trim_start_matches(['v', 'V']).trim_start_matches('.').to_string();
        if m.is_empty() || !m.chars().all(|c| c.is_ascii_digit() || c == '.') { "1".into() } else { m }
    });
    def.subtitle = def.subtitle.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    def.icon = {
        let ic = def.icon.trim().to_lowercase();
        if crate::svcgen::ALLOWED_ICONS.contains(&ic.as_str()) { ic } else { "cube".into() }
    };
    def.notes = def.notes.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let accent = crate::svcgen::normalize_hex(def.accent.as_deref());
    def.accent = accent.clone();
    let am = def.accent_mode.as_deref().unwrap_or("").trim().to_lowercase();
    def.accent_mode = Some(if !am.is_empty() {
        if am == "manual" { "manual".into() } else { "auto".into() }
    } else if accent.is_some() { "manual".into() } else { "auto".into() });
    def.logo_url = def.logo_url.take().map(|s| s.trim().to_string()).filter(|s| {
        !s.is_empty() && (s.to_lowercase().starts_with("http://") || s.to_lowercase().starts_with("https://"))
    });
    def.cwd = def.cwd.take().map(|s| crate::winutil::expand_env(s.trim())).filter(|s| !s.is_empty());
    def.web = if def.web_access.is_some() {
        // Web 服务的外观地址由 webAccess + 地址/端口字段统一计算，不再单独写死。
        None
    } else {
        let w = def.web.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        match w {
            Some(w) if !w.contains("://") => {
                if Regex::new(r"(?i)^(localhost|127\.0\.0\.1|\d{1,3}(\.\d{1,3}){3})(:\d+)?").unwrap().is_match(&w) {
                    Some(format!("http://{w}"))
                } else {
                    warnings.push(crate::i18n::tr("web 不是有效的 http/https 地址，已忽略").into());
                    None
                }
            }
            other => other,
        }
    };
    def.schema = None;

    // 模板里保留「无 exe 但有 args」的命令形状；实例可以用自己的 exe 来补。
    let mut procs: Vec<ProcSpec> = Vec::new();
    for mut p in def.processes.drain(..) {
        let exe = crate::winutil::expand_env(p.exe.trim().trim_matches('"'));
        if exe.is_empty() && p.args.is_empty() && p.cwd.is_none() {
            continue;
        }
        p.exe = exe;
        p.cwd = p.cwd.take().map(|s| crate::winutil::expand_env(s.trim())).filter(|s| !s.is_empty());
        p.elevated = false;
        procs.push(p);
    }
    def.processes = procs;

    let st = def.status.take().unwrap_or_else(|| StatusSpec { kind: "none".into(), ..Default::default() });
    let st_kind = st.kind.trim().to_lowercase();
    def.status = Some(match st_kind.as_str() {
        "port" => {
            if st.port < 1 || st.port > 65535 {
                warnings.push(crate::i18n::tr("状态检测的端口不在 1–65535 范围内，已改为 none").into());
                StatusSpec { kind: "none".into(), ..Default::default() }
            } else {
                StatusSpec { kind: "port".into(), port: st.port, cmd_match: st.cmd_match.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()), process_name: None }
            }
        }
        "process" => {
            let pn = st.process_name.unwrap_or_default().trim().trim_end_matches(".exe").to_string();
            if pn.is_empty() {
                warnings.push(crate::i18n::tr("进程名称为空，状态检测已改为 none").into());
                StatusSpec { kind: "none".into(), ..Default::default() }
            } else {
                StatusSpec { kind: "process".into(), process_name: Some(pn), port: 0, cmd_match: None }
            }
        }
        _ => StatusSpec { kind: "none".into(), ..Default::default() },
    });

    let mut fields: Vec<FieldSpec> = Vec::new();
    let mut keys = std::collections::HashSet::new();
    let web_keys: Vec<String> = def
        .web_access
        .as_ref()
        .map(|w| {
            [w.host_field.clone(), w.port_field.clone()]
                .into_iter()
                .flatten()
                .filter(|k| !k.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    for mut f in def.fields.drain(..) {
        let mut key = f.key.trim().to_string();
        let arg = f.arg.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let env = f.env.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if key.is_empty() {
            if let Some(a) = &arg {
                key = a.trim_start_matches('-').to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
            } else if let Some(e) = &env {
                key = e.to_lowercase();
            }
        }
        if key.is_empty() || !keys.insert(key.to_lowercase()) { continue; }
        if arg.is_none() && env.is_none() && !web_keys.iter().any(|k| k.eq_ignore_ascii_case(&key)) {
            warnings.push(crate::tf!("字段 {key} 没有 arg 或 env（也不属于 Web 地址/端口），已忽略"));
            continue;
        }
        let kind = f.kind.trim().to_lowercase();
        f.kind = if matches!(kind.as_str(), "text" | "number" | "bool" | "select" | "path" | "folder" | "password") { kind } else { "text".into() };
        f.key = key.clone();
        f.label = if f.label.trim().is_empty() { key } else { f.label.trim().to_string() };
        f.arg = arg;
        f.env = env;
        f.group = if f.group.eq_ignore_ascii_case("advanced") { "advanced".into() } else { "basic".into() };
        f.default = f.default.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        f.options = f.options.take().map(|opts| opts.into_iter().filter(|o| !o.value.trim().is_empty()).collect::<Vec<OptionSpec>>()).filter(|v| !v.is_empty());
        fields.push(f);
    }
    def.fields = fields;

    if let Some(mut wa) = def.web_access.take() {
        wa.host_field = wa.host_field.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.port_field = wa.port_field.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.host_default = wa.host_default.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.port_default = wa.port_default.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.config_field = wa.config_field.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.host_path = wa.host_path.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.port_path = wa.port_path.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.port_env = wa.port_env.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        wa.scheme = Some(wa.scheme.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("http").to_string());
        let has_host = wa.host_field.is_some() || wa.host_default.is_some();
        let has_port = wa.port_field.is_some() || wa.port_default.is_some();
        if !has_host && !has_port {
            warnings.push(crate::i18n::tr("webAccess 至少需要地址字段或端口字段，已忽略").into());
        } else {
            def.web_access = Some(wa);
        }
    }
    def.web = crate::web::effective_url(def, None).or_else(|| def.web.clone());
    let sync_port = if def.web_access.as_ref().map(|a| a.port_is_status.unwrap_or(true)).unwrap_or(false) {
        crate::web::port_value(def, None).parse::<i32>().ok().filter(|p| (1..=65535).contains(p))
    } else {
        None
    };
    if let (Some(st), Some(port)) = (def.status.as_mut(), sync_port) {
        if st.kind == "port" {
            st.port = port;
        }
    }
    if let Some(dep) = def.deploy.as_mut() {
        dep.repo = dep.repo.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        dep.branch = dep.branch.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        dep.dir = dep.dir.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        dep.exe = dep.exe.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        dep.cwd = dep.cwd.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        dep.secondary_exes = dep.secondary_exes.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        dep.steps = dep.steps.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        dep.bundled.retain(|b| !b.asset.trim().is_empty() && !b.path.trim().is_empty());
        let repo_ok = dep.repo.as_deref().map(|r| crate::lookup::normalize_repo(r).is_some()).unwrap_or(true);
        if !repo_ok {
            warnings.push(crate::i18n::tr("deploy.repo 不是有效的 GitHub 仓库，已忽略部署配置").into());
            def.deploy = None;
        } else if let Some(r) = dep.repo.as_deref() {
            dep.repo = crate::lookup::normalize_repo(r).or_else(|| Some(r.to_string()));
        }
    }

    if let Some(cfs) = def.config_files.take() {
        let mut clean: Vec<ConfigFileSpec> = cfs.into_iter().filter(|c| !c.key.trim().is_empty()).collect();
        for c in &mut clean {
            if c.label.trim().is_empty() { c.label = c.key.clone(); } else { c.label = c.label.trim().to_string(); }
            c.desc = c.desc.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if !clean.is_empty() { def.config_files = Some(clean); }
    }

    if let Some(mut u) = def.update.take() {
        u.kind = u.kind.trim().to_lowercase();
        match u.kind.as_str() {
            "github-release" | "github-commits" | "github-tags" => {
                let raw_repo = u.repo.clone().unwrap_or_default();
                if raw_repo.trim().is_empty() {
                    warnings.push(crate::i18n::tr("update.repo 为空，已忽略更新配置").into());
                } else if let Some(nr) = crate::lookup::normalize_repo(&raw_repo) {
                    u.repo = Some(nr);
                    if u.current_type.trim().is_empty() { u.current_type = "exe".into(); }
                    u.current_type = u.current_type.trim().to_lowercase();
                    if let Some(it) = u.install_type.take() {
                        let t = it.trim().to_lowercase();
                        u.install_type = if t.is_empty() { None } else { Some(t) };
                    }
                    def.update = Some(u);
                } else {
                    warnings.push(crate::i18n::tr("update.repo 不是有效的 GitHub 仓库（需要 owner/repo 或 GitHub 链接），已忽略更新配置").into());
                }
            }
            "pypi" => {
                if u.package.as_deref().unwrap_or("").trim().is_empty() {
                    warnings.push(crate::i18n::tr("update.package 为空，已忽略更新配置").into());
                } else {
                    def.update = Some(u);
                }
            }
            "npm" => {
                if u.package.as_deref().unwrap_or("").trim().is_empty() {
                    warnings.push(crate::i18n::tr("update.package 为空，已忽略更新配置").into());
                } else {
                    u.package = u.package.take().map(|s| s.trim().to_string());
                    if u.current_type.trim().is_empty() {
                        u.current_type = "npm".into();
                    }
                    u.current_type = u.current_type.trim().to_lowercase();
                    if let Some(it) = u.install_type.take() {
                        let t = it.trim().to_lowercase();
                        u.install_type = if t.is_empty() { None } else { Some(t) };
                    }
                    def.update = Some(u);
                }
            }
            "none" => {
                if u.current_version.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                    def.update = Some(u);
                }
            }
            _ => warnings.push(crate::i18n::tr("update.kind 不受支持，已忽略更新配置").into()),
        }
    }

    if def.order <= 0.0 {
        let max_order = existing.iter().map(|s| s.order).filter(|o| *o > 0.0).fold(0.0_f64, f64::max);
        def.order = max_order + 10.0;
    }
    warnings
}

pub fn validate_schema_for_save(def: &mut ServiceDef, existing_schemas: &[ServiceDef], allow_existing_id: Option<&str>) -> Option<String> {
    let id_re = Regex::new(r"^[a-z0-9][a-z0-9_-]{0,47}$").unwrap();
    if !id_re.is_match(&def.id) {
        return Some(crate::i18n::tr("模板 ID 只能使用小写字母、数字、- 和 _，以字母或数字开头，最多 48 个字符").into());
    }
    if existing_schemas.iter().any(|x| {
        !allow_existing_id.map(|a| a.eq_ignore_ascii_case(&x.id)).unwrap_or(false)
            && x.id.eq_ignore_ascii_case(&def.id)
    }) {
        return Some(crate::tf!("已经存在 ID 为「{}」的模板，请换一个 ID", def.id));
    }
    if def.name.trim().is_empty() {
        return Some(crate::i18n::tr("模板名称不能为空").into());
    }
    if def.name.chars().count() > 80 {
        return Some(crate::i18n::tr("模板名称不能超过 80 个字符").into());
    }
    if let Some(st) = &def.status {
        let k = st.kind.to_lowercase();
        if k == "port" && (st.port < 1 || st.port > 65535) {
            return Some(crate::i18n::tr("状态检测选了「监听端口」，请填写 1–65535 之间的端口号（或改选「不检测」）").into());
        }
        if k == "process" && st.process_name.as_deref().unwrap_or("").trim().is_empty() {
            return Some(crate::i18n::tr("状态检测选了「进程名」，请填写进程名（例如 cloudflared，不带 .exe）").into());
        }
    }
    None
}

fn max_service_order(existing: &[ServiceDef], paths: &AppPaths) -> f64 {
    let store = crate::config::ConfigStore::new(paths.clone());
    let mut m = existing.iter().map(|s| s.order).fold(0.0_f64, f64::max);
    for s in store.load_services() {
        if s.order > m { m = s.order; }
    }
    m
}

/// 从模板创建一个新的用户服务实例（只写 services 目录下的实例文件）。返回新实例。
pub fn create_instance_from_schema(schema: &ServiceDef, existing: &[ServiceDef], paths: &AppPaths) -> Result<ServiceDef, String> {
    let id = crate::svcgen::suggest_unique_id(&schema.id, existing, paths);
    let order = max_service_order(existing, paths) + 10.0;
    let inst = ServiceDef {
        id: id.clone(),
        schema: Some(schema.id.clone()),
        order,
        ..Default::default()
    };
    let dir = paths.services_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join(format!("{id}.json"));
    let json = serde_json::to_string_pretty(&inst).map_err(|e| e.to_string())?;
    write_atomic(&target, &json)?;
    Ok(inst)
}

/// 自定义新增服务：表单内容存为一份用户私有模板，services 目录只写一个引用该模板的实例。
pub fn save_new_custom_service(def: &ServiceDef, paths: &AppPaths) -> Result<(), String> {
    // 自定义服务使用独立私有模板，避免覆盖同名内置模板。
    let mut schema_id = def.id.clone();
    if schema_exists(paths, &schema_id) {
        let base = format!("user-{schema_id}");
        schema_id = base.clone();
        let mut n = 2;
        while schema_exists(paths, &schema_id) {
            schema_id = format!("{base}-{n}");
            n += 1;
        }
    }
    let mut schema = def.clone();
    schema.id = schema_id.clone();
    schema.schema = None;
    schema.order = 999.0;
    save_schema_definition(&schema, paths)?;
    let inst = ServiceDef {
        id: def.id.clone(),
        schema: Some(schema_id.clone()),
        order: def.order,
        ..Default::default()
    };
    if let Err(e) = crate::svcgen::save_new_service(&inst, paths) {
        // 实例写入失败时回滚刚创建的私有模板，避免留下无主模板。
        let _ = fs::remove_file(paths.schemas_dir().join(format!("{}.json", schema_id)));
        return Err(e);
    }
    Ok(())
}

/// 保存用户实例的运行位置（可执行文件 / 工作目录 / 网页地址），不改模板。
pub fn save_instance_runtime_settings(id: &str, exe: &str, cwd: &str, web: &str, paths: &AppPaths) -> Result<(), String> {
    let Some((file, wrapped)) = crate::svcgen::find_service_file(id, paths) else {
        return Err(crate::i18n::tr("找不到这个服务的实例文件，可能已被删除或移动").into());
    };
    if wrapped {
        return Err(crate::i18n::tr("旧版聚合 services.json 不支持在此修改实例参数").into());
    }
    let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let mut inst: ServiceDef = serde_json::from_str(&sanitize_file_text(&text)).map_err(|e| e.to_string())?;
    let exe_v = crate::command::normalize_win_path(exe.trim());
    let cwd_v = crate::command::normalize_win_path(cwd.trim());
    let web_v = web.trim().to_string();
    if cwd_v.is_empty() { inst.cwd = None; } else { inst.cwd = Some(cwd_v.clone()); }
    if web_v.is_empty() { inst.web = None; } else { inst.web = Some(web_v); }
    if inst.processes.is_empty() {
        inst.processes.push(ProcSpec { exe: exe_v.clone(), ..Default::default() });
    } else {
        let p0 = &mut inst.processes[0];
        p0.exe = exe_v;
        // 清空工作目录时同步清掉 process[0] 的旧 cwd，否则旧的 cwd 仍会覆盖模板默认值。
        p0.cwd = if cwd_v.is_empty() { None } else { Some(cwd_v) };
    }
    let json = serde_json::to_string_pretty(&inst).map_err(|e| e.to_string())?;
    write_atomic(&file, &json)
}

/// 目录指纹：把目录内 `*.json` 的「文件名 + 字节数 + 修改时间纳秒」排序后做 FNV-1a。
///
/// 只用于判断「外部是否改过模板/实例文件」：不读内容、不解析 JSON，因此开销极小（一次目录枚举）。
/// 目录不存在或无 json 时返回同一个稳定值，不会因为目录缺失而反复抖动。
pub fn dir_fingerprint(dir: &Path) -> u64 {
    let mut rows: Vec<(String, u64, u128)> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let is_json = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("json"))
                .unwrap_or(false);
            if !is_json {
                continue;
            }
            let md = e.metadata().ok();
            let len = md.as_ref().map(|m| m.len()).unwrap_or(0);
            let ts = md
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            rows.push((name, len, ts));
        }
    }
    rows.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, len, ts) in rows {
        for b in name.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for b in len.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for b in ts.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// 模板目录 + 实例目录的合并指纹；任一目录里有外部改动都会变。
pub fn defs_fingerprint(paths: &AppPaths) -> u64 {
    dir_fingerprint(&paths.schemas_dir()) ^ dir_fingerprint(&paths.services_dir()).rotate_left(17)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FieldSpec, ProcSpec};

    #[test]
    fn merge_template_and_instance_keeps_instance_paths_and_template_args() {
        let schema = ServiceDef {
            id: "demo".into(),
            name: "演示服务".into(),
            subtitle: Some("模板副标题".into()),
            icon: "cube".into(),
            web: Some("http://127.0.0.1:1234".into()),
            fields: vec![FieldSpec { key: "port".into(), label: "端口".into(), arg: Some("--port".into()), default: Some("1234".into()), ..Default::default() }],
            processes: vec![ProcSpec { exe: String::new(), args: vec!["serve".into(), "--port".into(), "{port}".into()], ..Default::default() }],
            ..Default::default()
        };
        let inst = ServiceDef {
            id: "demo-2".into(),
            schema: Some("demo".into()),
            order: 50.0,
            cwd: Some("D:\\demo".into()),
            processes: vec![ProcSpec { exe: "D:\\demo\\demo.exe".into(), ..Default::default() }],
            ..Default::default()
        };
        let merged = merge_schema_instance(&schema, &inst);
        assert_eq!(merged.id, "demo-2");
        assert_eq!(merged.name, "演示服务");
        assert_eq!(merged.cwd.as_deref(), Some("D:\\demo"));
        assert_eq!(merged.processes[0].exe, "D:\\demo\\demo.exe");
        assert_eq!(merged.processes[0].args, vec!["serve", "--port", "{port}"]);
        assert_eq!(merged.fields[0].default.as_deref(), Some("1234"));
    }

    #[test]
    fn repo_schemas_are_sanitized_templates() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("config").join("schemas");
        let mut map: BTreeMap<String, ServiceDef> = BTreeMap::new();
        for e in fs::read_dir(&root).unwrap().flatten() {
            let p = e.path();
            if p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("index.json")).unwrap_or(false) { continue; }
            if p.extension().map(|x| x == "json").unwrap_or(false) {
                if let Ok(text) = fs::read_to_string(&p) {
                    if let Some(d) = parse_schema_text(&text) {
                        map.insert(d.id.to_lowercase(), d);
                    }
                }
            }
        }
        assert!(map.len() >= 8, "仓库 config/schemas 至少包含 8 个模板");
        let basalt = map.get("basalt").expect("basalt template");
        assert!(basalt.update.as_ref().and_then(|u| u.repo.clone()).is_some(), "git repo belongs to template");
        assert!(!basalt.name.is_empty());
        let cfg = basalt.fields.iter().find(|f| f.key == "config").unwrap();
        assert!(cfg.default.is_none(), "machine path default must not live in template");
        let key = basalt.fields.iter().find(|f| f.key == "apiKey").unwrap();
        assert!(key.default.is_none(), "secret default must not live in template");
        assert_eq!(basalt.processes[0].exe, "", "local exe path must not live in template");
        assert!(!basalt.processes[0].args.is_empty(), "generic args shape stays in template");
        let et = map.get("easytier").unwrap();
        assert!(et.fields.iter().find(|f| f.key == "network-secret").map(|f| f.default.is_none()).unwrap_or(true));
        let lib = map.get("libretv").unwrap();
        assert_eq!(lib.processes[0].exe, "node.exe");
    }

    #[test]
    fn config_store_loads_instance_on_top_of_schema() {
        let dir = std::env::temp_dir().join(format!("ail_schema_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = AppPaths::with_dir(&dir);
        fs::create_dir_all(paths.schemas_dir()).unwrap();
        fs::create_dir_all(paths.services_dir()).unwrap();
        fs::write(paths.schemas_dir().join("demo.json"), r#"{
            "id":"demo","name":"模板名称","icon":"cube","cwd":null,
            "processes":[{"exe":"","args":["serve","--port","{port}"],"env":{},"elevated":false,"shell":false,"cwd":null}],
            "fields":[{"key":"port","label":"端口","arg":"--port","group":"basic","kind":"number","default":"8080"}],
            "update":{"kind":"github-release","repo":"owner/demo","currentType":"exe","zipStripRoot":true}
        }"#).unwrap();
        fs::write(paths.services_dir().join("demo.json"), r#"{
            "id":"demo","schema":"demo","order":42,"cwd":"D:\\demo",
            "processes":[{"exe":"D:\\demo\\demo.exe","args":[],"env":{},"elevated":false,"shell":false,"cwd":"D:\\demo"}],
            "update":{"currentPath":"D:\\demo\\demo.exe","toDir":"D:\\demo"}
        }"#).unwrap();
        let store = crate::config::ConfigStore::new(paths.clone());
        let defs = store.load_services();
        let d = defs.iter().find(|d| d.id == "demo").expect("merged service");
        assert_eq!(d.name, "模板名称");
        assert_eq!(d.schema.as_deref(), Some("demo"));
        assert_eq!(d.order, 42.0);
        assert_eq!(d.cwd.as_deref(), Some("D:\\demo"));
        assert_eq!(d.processes[0].exe, "D:\\demo\\demo.exe");
        assert_eq!(d.processes[0].args, vec!["serve", "--port", "{port}"]);
        let u = d.update.as_ref().unwrap();
        assert_eq!(u.kind, "github-release");
        assert_eq!(u.repo.as_deref(), Some("owner/demo"));
        assert_eq!(u.current_path.as_deref(), Some("D:\\demo\\demo.exe"));
        assert_eq!(u.to_dir.as_deref(), Some("D:\\demo"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_from_schema_then_save_instance_runtime_keeps_template_untouched() {
        let dir = std::env::temp_dir().join(format!("ail_schema_flow_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = AppPaths::with_dir(&dir);
        fs::create_dir_all(paths.schemas_dir()).unwrap();
        fs::create_dir_all(paths.services_dir()).unwrap();
        let schema_json = r#"{
            "id":"flow","name":"流程模板","icon":"cube","web":"http://127.0.0.1:9000",
            "processes":[{"exe":"","args":["serve","--port","{port}"],"env":{},"elevated":false,"shell":false,"cwd":null}],
            "fields":[{"key":"port","label":"端口","arg":"--port","group":"basic","kind":"number","default":"9000"}]
        }"#;
        fs::write(paths.schemas_dir().join("flow.json"), schema_json).unwrap();
        let schema = load_schema(&paths, "flow").expect("template");
        let inst = create_instance_from_schema(&schema, &[], &paths).expect("create instance");
        assert_eq!(inst.id, "flow");
        assert_eq!(inst.schema.as_deref(), Some("flow"));
        let store = crate::config::ConfigStore::new(paths.clone());
        let defs = store.load_services();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "流程模板");
        assert!(defs[0].processes[0].exe.is_empty());

        save_instance_runtime_settings(&inst.id, r"D:\Apps\flow\flow.exe", r"D:\Apps\flow", "http://127.0.0.1:9001", &paths).unwrap();
        let defs = store.load_services();
        let d = &defs[0];
        assert_eq!(d.processes[0].exe, r"D:\Apps\flow\flow.exe");
        assert_eq!(d.cwd.as_deref(), Some(r"D:\Apps\flow"));
        assert_eq!(d.web.as_deref(), Some("http://127.0.0.1:9001"));
        assert_eq!(d.processes[0].args, vec!["serve", "--port", "{port}"]);
        // 模板文件未被实例保存改写
        let after_tpl = fs::read_to_string(paths.schemas_dir().join("flow.json")).unwrap();
        assert_eq!(after_tpl, schema_json);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_merge_keeps_template_kind_and_instance_paths() {
        let schema = ServiceDef {
            id: "x".into(),
            update: Some(UpdateSpec { kind: "github-release".into(), repo: Some("a/b".into()), current_type: "cmd".into(), install_type: Some("file".into()), ..Default::default() }),
            ..Default::default()
        };
        let mut inst = ServiceDef { id: "x".into(), schema: Some("x".into()), ..Default::default() };
        inst.update = Some(UpdateSpec { current_path: Some("D:\\x\\x.exe".into()), to_path: Some("D:\\x\\x.exe".into()), note: Some("本地说明".into()), ..Default::default() });
        let m = merge_schema_instance(&schema, &inst);
        let u = m.update.unwrap();
        assert_eq!(u.kind, "github-release");
        assert_eq!(u.repo.as_deref(), Some("a/b"));
        assert_eq!(u.current_type, "cmd");
        assert_eq!(u.current_path.as_deref(), Some("D:\\x\\x.exe"));
        assert_eq!(u.to_path.as_deref(), Some("D:\\x\\x.exe"));
        assert_eq!(u.install_type.as_deref(), Some("file"));
    }
}