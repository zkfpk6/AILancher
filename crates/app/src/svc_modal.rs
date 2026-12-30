use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
// 新增 / 编辑服务弹窗（对齐 C# `newServiceModal`：本地路径探测、Git 在线查询、AI 生成/完善、完整表单与 JSON 双模式、参数字段编辑、保存校验与规范化）。

use crate::FluentBuilder;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ail_core::models::{FieldSpec, ProcSpec, ServiceDef, StatusSpec, UpdateSpec};
use ail_core::{ai, lookup, schemas, svcgen};
use arc_gpui::gpui_kit::{
    div, px, AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use crate::icons;
use crate::jobs::{self, spawn_bg};
use crate::modals::Modal;
use crate::shell::{Root, ToastLevel};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets::{self, BtnKind};
use crate::win_dialog;

const P: &str = "ns:";

fn ik(suffix: &str) -> String { format!("{P}{suffix}") }
fn fkey(fid: u64, suffix: &str) -> String { format!("ns:f:{fid}:{suffix}") }

#[derive(Clone)]
pub struct SvcModalState {
    pub is_new: bool,
    /// true = 编辑/新建服务模板（Schema）；false = 自定义新增服务或旧版整份服务实例编辑。
    pub schema_mode: bool,
    pub edit_id: Option<String>,
    pub raw_def: Option<ServiceDef>,
    pub mode_json: bool,
    pub inputs_loaded: bool,
    pub busy: bool,
    pub form_error: Option<String>,
    pub warnings: Vec<String>,
    pub probe_busy: bool,
    pub lookup_busy: bool,
    pub ai_busy: bool,
    pub need_setup: bool,
    pub probe_hint: String,
    pub ai_summary: String,
    pub candidates: Vec<svcgen::ServiceCandidate>,
    pub online: Option<lookup::OnlineLookupResult>,
    pub last_probe: Option<svcgen::ServiceProbeResult>,
    pub status_type: String,
    pub update_kind: String,
    pub current_type: String,
    pub install_type: String,
    pub zip_strip_root: bool,
    pub cur_version_detected: String,
    pub field_rows: Vec<(u64, FieldSpec)>,
    pub next_fid: u64,
}

impl SvcModalState {
    /// 自定义新增服务（同时保存一份私有模板 + 实例）。
    pub fn for_new() -> Self { Self::base(true, None, None, false) }
    /// 新建空白模板。
    pub fn for_new_schema() -> Self { Self::base(true, None, None, true) }
    /// 编辑服务模板（Schema）。
    pub fn for_edit_schema(def: &ServiceDef) -> Self { Self::base(false, Some(def.id.clone()), Some(def.clone()), true) }
    /// 旧版没有模板引用的整份服务定义编辑。
    pub fn for_edit(def: &ServiceDef) -> Self { Self::base(false, Some(def.id.clone()), Some(def.clone()), false) }

    fn base(is_new: bool, edit_id: Option<String>, raw_def: Option<ServiceDef>, schema_mode: bool) -> Self {
        Self {
            is_new, schema_mode, edit_id, raw_def,
            mode_json: false, inputs_loaded: false, busy: false, form_error: None, warnings: Vec::new(),
            probe_busy: false, lookup_busy: false, ai_busy: false, need_setup: false,
            probe_hint: String::new(), ai_summary: String::new(), candidates: Vec::new(),
            online: None, last_probe: None, status_type: "none".into(), update_kind: "none".into(),
            current_type: "exe".into(), install_type: String::new(), zip_strip_root: false,
            cur_version_detected: String::new(), field_rows: Vec::new(), next_fid: 1,
        }
    }
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim().to_string();
    if t.is_empty() { None } else { Some(t) }
}

pub fn normalize_repo_input(raw: &str) -> Option<String> {
    let mut t = raw.trim().trim_end_matches('/').to_string();
    if t.is_empty() { return None; }
    if let Some(i) = t.find("github.com/") { t = t[i + "github.com/".len()..].to_string(); }
    if let Some(i) = t.find("github.com:") { t = t[i + "github.com:".len()..].to_string(); }
    t = t.trim_start_matches('/').to_string();
    let parts: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 { return None; }
    let owner = parts[0].trim();
    let mut repo = parts[1].trim().to_string();
    if let Some(s) = repo.strip_suffix(".git") { repo = s.to_string(); }
    if owner.is_empty() || repo.is_empty() { return None; }
    if !owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') { return None; }
    if !repo.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) { return None; }
    Some(format!("{owner}/{repo}"))
}

fn repo_error_msg() -> &'static str {
    ail_core::i18n::tr("Git 仓库地址格式不对：请填 owner/repo（如 cloudflare/cloudflared）或 https://github.com/owner/repo")
}

fn put_input(root: &mut Root, key: &str, val: &str, window: &mut Window, cx: &mut Context<Root>) {
    uf::input_ent(root, key, window, cx, val, "", false);
    uf::set_input(root, key, val, window, cx);
}

fn put_area(root: &mut Root, key: &str, val: &str, window: &mut Window, cx: &mut Context<Root>) {
    uf::area_ent(root, key, window, cx, val, "");
    uf::set_area(root, key, val, window, cx);
}

fn write_field_row(root: &mut Root, fid: u64, f: &FieldSpec, window: &mut Window, cx: &mut Context<Root>) {
    put_input(root, &fkey(fid, "key"), &f.key, window, cx);
    put_input(root, &fkey(fid, "label"), &f.label, window, cx);
    put_input(root, &fkey(fid, "kind"), &f.kind, window, cx);
    put_input(root, &fkey(fid, "group"), &f.group, window, cx);
    put_input(root, &fkey(fid, "mode"), if f.env.as_deref().map(|s| !s.is_empty()).unwrap_or(false) { "env" } else { "arg" }, window, cx);
    put_input(root, &fkey(fid, "arg"), f.arg.as_deref().unwrap_or(""), window, cx);
    put_input(root, &fkey(fid, "env"), f.env.as_deref().unwrap_or(""), window, cx);
    put_input(root, &fkey(fid, "default"), f.default.as_deref().unwrap_or(""), window, cx);
    put_input(root, &fkey(fid, "unit"), f.unit.as_deref().unwrap_or(""), window, cx);
    put_input(root, &fkey(fid, "desc"), f.desc.as_deref().unwrap_or(""), window, cx);
}

fn populate_form(root: &mut Root, def: &ServiceDef, path_hint: &str, window: &mut Window, cx: &mut Context<Root>) {
    uf::drop_prefix(root, P);
    let p0 = def.processes.first().cloned().unwrap_or_else(|| ProcSpec {
        exe: String::new(), args: Vec::new(), env: BTreeMap::new(), elevated: false, shell: false, cwd: None,
    });
    let path_val = if !path_hint.trim().is_empty() {
        path_hint.to_string()
    } else if Path::new(&p0.exe).is_absolute() {
        p0.exe.clone()
    } else {
        let cwd = def.cwd.clone().or(p0.cwd.clone()).unwrap_or_default();
        if !cwd.is_empty() { format!("{}\\{}", cwd.trim_end_matches('\\'), p0.exe) } else { p0.exe.clone() }
    };
    put_input(root, &ik("path"), &path_val, window, cx);
    put_input(root, &ik("id"), &def.id, window, cx);
    put_input(root, &ik("name"), &def.name, window, cx);
    put_input(root, &ik("subtitle"), def.subtitle.as_deref().unwrap_or(""), window, cx);
    put_input(root, &ik("icon"), if def.icon.is_empty() { "cube" } else { &def.icon }, window, cx);
    put_input(root, &ik("accent"), def.accent.as_deref().unwrap_or(""), window, cx);
    put_input(root, &ik("web"), def.web.as_deref().unwrap_or(""), window, cx);
    put_input(root, &ik("order"), &format!("{}", def.order as i64), window, cx);
    put_input(root, &ik("templateMinor"), def.template_minor.as_deref().unwrap_or("1"), window, cx);
    put_input(root, &ik("logoUrl"), def.logo_url.as_deref().unwrap_or(""), window, cx);
    put_input(root, &ik("cwd"), def.cwd.as_deref().or(p0.cwd.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("exe"), &p0.exe, window, cx);
    put_area(root, &ik("argsText"), &p0.args.join("\n"), window, cx);
    put_area(root, &ik("envText"), &p0.env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"), window, cx);
    put_area(root, &ik("notes"), def.notes.as_deref().unwrap_or(""), window, cx);

    let st = def.status.clone().unwrap_or(StatusSpec { kind: "none".into(), port: 0, process_name: None, cmd_match: None });
    let st_type = match st.kind.as_str() { "port" => "port", "process" => "process", _ => "none" }.to_string();
    put_input(root, &ik("statusPort"), &if st.port > 0 { st.port.to_string() } else { String::new() }, window, cx);
    put_input(root, &ik("statusProc"), st.process_name.as_deref().unwrap_or(""), window, cx);
    put_input(root, &ik("statusMatch"), st.cmd_match.as_deref().unwrap_or(""), window, cx);

    let u = def.update.clone();
    let mut ukind = "none".to_string();
    let mut utype = "exe".to_string();
    let mut uzip = false;
    let mut uinsttype = String::new();
    if let Some(u) = &u {
        ukind = if u.kind.is_empty() {
            if u.repo.as_deref().map(|s| !s.is_empty()).unwrap_or(false) { "github-release".into() } else { "none".into() }
        } else { u.kind.clone() };
        utype = if u.current_type.is_empty() { "exe".into() } else { u.current_type.clone() };
        uzip = u.zip_strip_root;
        uinsttype = u.install_type.clone().unwrap_or_default();
    }
    put_input(root, &ik("repoUrl"), u.as_ref().and_then(|u| u.repo.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("pypiPackage"), u.as_ref().and_then(|u| u.package.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("currentVersion"), u.as_ref().and_then(|u| u.current_version.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("currentPath"), u.as_ref().and_then(|u| u.current_path.as_deref()).unwrap_or(""), window, cx);
    put_area(root, &ik("currentArgsText"), &u.as_ref().and_then(|u| u.current_args.as_ref()).map(|a| a.join("\n")).unwrap_or_default(), window, cx);
    put_input(root, &ik("currentRegex"), u.as_ref().and_then(|u| u.current_regex.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("assetRegex"), u.as_ref().and_then(|u| u.asset_regex.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("toPath"), u.as_ref().and_then(|u| u.to_path.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("toDir"), u.as_ref().and_then(|u| u.to_dir.as_deref()).unwrap_or(""), window, cx);
    put_input(root, &ik("updateNote"), u.as_ref().and_then(|u| u.note.as_deref()).unwrap_or(""), window, cx);

    let detected = root.update_mgr.detect_current(def).or_else(|| u.as_ref().and_then(|x| x.current_version.clone())).unwrap_or_default();
    let mut rows = Vec::new();
    let mut next = 1u64;
    for f in &def.fields {
        let fid = next;
        next += 1;
        write_field_row(root, fid, f, window, cx);
        rows.push((fid, f.clone()));
    }
    if let Some(Modal::Svc(s)) = root.modal.as_mut() {
        s.status_type = st_type;
        s.update_kind = ukind;
        s.current_type = utype;
        s.install_type = uinsttype;
        s.zip_strip_root = uzip;
        s.cur_version_detected = detected;
        s.field_rows = rows;
        s.next_fid = next + 100;
        s.inputs_loaded = true;
    }
}

fn build_def(st: &SvcModalState, get: &dyn Fn(&str) -> String, area: &dyn Fn(&str) -> String) -> ServiceDef {
    let mut def = st.raw_def.clone().unwrap_or_default();
    def.id = if st.is_new { get(&ik("id")).trim().to_lowercase() } else { st.edit_id.clone().unwrap_or_else(|| def.id.clone()) };
    def.name = {
        let n = get(&ik("name")).trim().to_string();
        if n.is_empty() { def.id.clone() } else { n }
    };
    def.subtitle = non_empty(get(&ik("subtitle")));
    // 主题色 / 图标 / 在线图标 / 模板小版本属于模板层：官方模板只读，自定义模板在「编辑模板」里修改；
    // 服务实例的参数编辑（schema_mode=false）一律保留模板决定的外观与版本，避免覆盖模板默认值。
    if st.schema_mode {
        let ico = get(&ik("icon")).trim().to_string();
        def.icon = if ico.is_empty() { "cube".into() } else { ico };
        def.accent = non_empty(get(&ik("accent")));
        def.accent_mode = if def.accent.is_some() { Some("manual".into()) } else { Some("auto".into()) };
        def.logo_url = non_empty(get(&ik("logoUrl")));
        def.template_minor = non_empty(get(&ik("templateMinor"))).or(Some("1".into()));
    }
    def.web = non_empty(get(&ik("web")));
    def.order = get(&ik("order")).trim().parse::<f64>().ok().filter(|o| *o > 0.0).unwrap_or(def.order);
    def.notes = non_empty(area(&ik("notes")));

    let cwd_v = get(&ik("cwd")).trim().to_string();
    def.cwd = if cwd_v.is_empty() { None } else { Some(cwd_v.clone()) };
    let exe = get(&ik("exe")).trim().to_string();
    let exe_final = if exe.is_empty() {
        def.processes.first().map(|p| p.exe.clone()).unwrap_or_default()
    } else { exe };
    let args = crate::parse_lines(&area(&ik("argsText")));
    let env = crate::parse_env_lines(&area(&ik("envText")));
    let mut p0 = def.processes.first().cloned().unwrap_or_else(|| ProcSpec { exe: String::new(), args: Vec::new(), env: BTreeMap::new(), elevated: false, shell: false, cwd: None });
    p0.exe = exe_final.clone();
    p0.args = args;
    p0.env = env;
    p0.cwd = if cwd_v.is_empty() { None } else { Some(cwd_v) };
    let mut procs: Vec<ProcSpec> = def.processes.iter().skip(1).cloned().collect();
    procs.insert(0, p0);
    def.processes = procs;

    def.status = Some(match st.status_type.as_str() {
        "port" => StatusSpec {
            kind: "port".into(),
            port: get(&ik("statusPort")).trim().parse::<i32>().unwrap_or(0),
            process_name: None,
            cmd_match: non_empty(get(&ik("statusMatch"))),
        },
        "process" => StatusSpec {
            kind: "process".into(), port: 0,
            process_name: non_empty(get(&ik("statusProc"))), cmd_match: None,
        },
        _ => StatusSpec { kind: "none".into(), port: 0, process_name: None, cmd_match: None },
    });

    let repo_raw = get(&ik("repoUrl")).trim().to_string();
    let mut uk = st.update_kind.clone();
    if uk == "none" && !repo_raw.is_empty() { uk = "github-release".into(); }
    let cv_typed = get(&ik("currentVersion")).trim().to_string();
    if !repo_raw.is_empty() || uk != "none" || !cv_typed.is_empty() || st.raw_def.as_ref().and_then(|d| d.update.as_ref()).is_some() {
        let mut u = st.raw_def.as_ref().and_then(|d| d.update.clone()).unwrap_or_else(|| UpdateSpec {
            kind: "none".into(), repo: None, feed_url: None, package: None, prerelease: false, tag_regex: None, note: None,
            current_type: "exe".into(), current_path: None, current_args: None, current_regex: None,
            current_property: None, current_name: None, current_version: None, install_type: None,
            asset_regex: None, to_path: None, to_dir: None, zip_strip_root: false, command_exe: None,
            command_args: None, stop_before: false,
        });
        u.kind = uk.clone();
        if uk == "pypi" || uk == "npm" {
            u.package = non_empty(get(&ik("pypiPackage")));
            if uk == "npm" {
                u.repo = normalize_repo_input(&repo_raw).or_else(|| non_empty(repo_raw));
            } else {
                u.repo = None;
            }
        } else {
            u.repo = normalize_repo_input(&repo_raw).or_else(|| non_empty(repo_raw));
            u.package = None;
        }
        u.current_type = st.current_type.clone();
        u.current_path = non_empty(get(&ik("currentPath"))).or_else(|| if st.schema_mode || exe_final.is_empty() { None } else { Some(exe_final.clone()) });
        if u.current_type == "cmd" {
            let ca = crate::parse_lines(&area(&ik("currentArgsText")));
            u.current_args = if ca.is_empty() { None } else { Some(ca) };
            u.current_regex = non_empty(get(&ik("currentRegex")));
        } else if u.current_type == "file" {
            u.current_args = None;
            u.current_regex = non_empty(get(&ik("currentRegex")));
        } else {
            u.current_args = None;
            u.current_regex = None;
        }
        u.install_type = non_empty(st.install_type.clone());
        u.asset_regex = non_empty(get(&ik("assetRegex")));
        u.to_path = non_empty(get(&ik("toPath")));
        u.to_dir = non_empty(get(&ik("toDir")));
        u.zip_strip_root = st.zip_strip_root;
        u.note = non_empty(get(&ik("updateNote")));
        let orig_pinned = st.raw_def.as_ref().and_then(|d| d.update.as_ref()).and_then(|u| u.current_version.clone());
        u.current_version = if cv_typed.is_empty() || (cv_typed == st.cur_version_detected && orig_pinned.is_none()) {
            None
        } else { Some(cv_typed) };
        def.update = Some(u);
    } else {
        def.update = None;
    }

    let mut new_fields: Vec<FieldSpec> = Vec::new();
    for (fid, base_f) in &st.field_rows {
        let mut f = base_f.clone();
        let arg_v = get(&fkey(*fid, "arg")).trim().to_string();
        let env_v = get(&fkey(*fid, "env")).trim().to_string();
        let mode = get(&fkey(*fid, "mode")).trim().to_string();
        let k_typed = get(&fkey(*fid, "key")).trim().to_string();
        f.key = if k_typed.is_empty() {
            let auto = if mode == "env" { env_v.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>() } else { arg_v.trim_start_matches('-').to_string() };
            auto.trim_matches('_').to_string()
        } else { k_typed };
        f.label = {
            let l = get(&fkey(*fid, "label")).trim().to_string();
            if l.is_empty() { f.key.clone() } else { l }
        };
        f.kind = { let k = get(&fkey(*fid, "kind")).trim().to_string(); if k.is_empty() { "text".into() } else { k } };
        f.group = if get(&fkey(*fid, "group")).trim() == "advanced" { "advanced".into() } else { "basic".into() };
        if mode == "env" || (!env_v.is_empty() && arg_v.is_empty()) {
            f.env = if env_v.is_empty() { None } else { Some(env_v) };
            f.arg = None;
        } else {
            f.arg = if arg_v.is_empty() { None } else { Some(arg_v) };
            f.env = None;
        }
        f.default = non_empty(get(&fkey(*fid, "default")));
        f.unit = non_empty(get(&fkey(*fid, "unit")));
        f.desc = non_empty(get(&fkey(*fid, "desc")));
        if !f.key.is_empty() { new_fields.push(f); }
    }
    def.fields = new_fields;
    def
}

// =========================================================================
// Root 方法：打开 / 探测 / 查询 / AI / 保存
// =========================================================================

impl Root {
    pub fn open_new_service_modal(&mut self, cx: &mut Context<Root>) {
        self.pick_fresh = true;
        self.modal = Some(Modal::PickSchema);
        cx.notify();
    }

    pub fn open_new_custom_service_modal(&mut self, cx: &mut Context<Root>) {
        self.ns_seq += 1;
        self.svc_epoch = self.svc_epoch.wrapping_add(1);
        self.svc_closing = false;
        uf::drop_prefix(self, P);
        self.modal = Some(Modal::Svc(SvcModalState::for_new()));
        cx.notify();
    }

    pub fn open_new_schema_modal(&mut self, cx: &mut Context<Root>) {
        self.ns_seq += 1;
        self.svc_epoch = self.svc_epoch.wrapping_add(1);
        self.svc_closing = false;
        uf::drop_prefix(self, P);
        self.modal = Some(Modal::Svc(SvcModalState::for_new_schema()));
        cx.notify();
    }

    pub fn open_edit_service_modal(&mut self, id: &str, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id == id).cloned() else {
            self.toast(ail_core::i18n::tr("找不到该服务的定义"), ToastLevel::Error, cx);
            return;
        };
        let st = if let Some(sid) = def.schema.clone() {
            if schemas::is_official_schema_id(&sid) {
                self.toast(
                    ail_core::i18n::tr("官方模板受保护，不能编辑或覆盖；请用「编辑参数」调整当前服务，或新建自定义模板"),
                    ToastLevel::Info,
                    cx,
                );
                return;
            }
            match schemas::load_schema(&self.paths, &sid) {
                Some(schema) => SvcModalState::for_edit_schema(&schema),
                None => {
                    self.toast(ail_core::tf!("找不到服务引用的模板：{sid}（模板可能正在同步）"), ToastLevel::Error, cx);
                    return;
                }
            }
        } else {
            SvcModalState::for_edit(&def)
        };
        self.ns_seq += 1;
        self.svc_epoch = self.svc_epoch.wrapping_add(1);
        self.svc_closing = false;
        uf::drop_prefix(self, P);
        self.modal = Some(Modal::Svc(st));
        cx.notify();
    }

    /// 从模板创建新的用户服务实例，然后直接打开「编辑参数」抽屉让用户配置本机路径与参数。
    pub fn instantiate_schema(&mut self, schema_id: &str, cx: &mut Context<Root>) {
        let schemas_list = schemas::load_schemas(&self.paths);
        let Some(schema) = schemas_list.iter().find(|s| s.id.eq_ignore_ascii_case(schema_id)).cloned() else {
            self.toast(ail_core::i18n::tr("找不到这个服务模板"), ToastLevel::Error, cx);
            return;
        };
        let existing = self.defs.clone();
        match schemas::create_instance_from_schema(&schema, &existing, &self.paths) {
            Ok(inst) => {
                let id = inst.id.clone();
                self.modal = None;
                self.reload_services(cx);
                self.selected = Some(id.clone());
                self.open_drawer(&id, cx);
                self.toast(ail_core::tf!("已从「{}」模板创建服务，请在右侧配置本机路径和参数", schema.name), ToastLevel::Ok, cx);
            }
            Err(e) => {
                self.toast(ail_core::tf!("创建服务失败：{e}"), ToastLevel::Error, cx);
            }
        }
        cx.notify();
    }

    pub fn start_ns_probe(&mut self, path: &str, window: &mut Window, cx: &mut Context<Root>) {
        let path = path.trim().to_string();
        if path.is_empty() {
            self.toast(ail_core::i18n::tr("请先填写或选择一个本地程序 / 目录路径"), ToastLevel::Info, cx);
            return;
        }
        self.ns_seq += 1;
        let seq = self.ns_seq;
        uf::set_input(self, &ik("path"), &path, window, cx);
        if let Some(Modal::Svc(st)) = self.modal.as_mut() {
            st.probe_busy = true;
            st.form_error = None;
            st.probe_hint = ail_core::i18n::tr("正在解析本地文件、包信息、启动参数与 README 线索…").into();
        }
        let existing = self.defs.clone();
        let paths = self.paths.clone();
        let p2 = path.clone();
        spawn_bg(cx, move || jobs::BgMsg::ProbeDone { seq, path: p2, res: svcgen::probe(&path, &existing, &paths) });
        cx.notify();
    }

    pub fn start_ns_lookup(&mut self, cx: &mut Context<Root>) {
        let Some(st) = (match self.modal.as_ref() { Some(Modal::Svc(s)) => Some(s.clone()), _ => None }) else { return };
        let repo_raw = uf::val_of(self, cx, &ik("repoUrl"));
        let notes = uf::area_val(self, cx, &ik("notes"));
        let mut probe = st.last_probe.clone().unwrap_or_default();
        if probe.exe.is_empty() && probe.path.is_empty() {
            let def = build_def(&st, &|k| uf::val_of(self, cx, k), &|k| uf::area_val(self, cx, k));
            let pth = uf::val_of(self, cx, &ik("path"));
            probe = svcgen::probe_for_def(&def, if pth.is_empty() { None } else { Some(&pth) }, &self.defs, &self.paths);
        }
        self.ns_seq += 1;
        let seq = self.ns_seq;
        if let Some(Modal::Svc(s)) = self.modal.as_mut() {
            s.lookup_busy = true;
            s.form_error = None;
        }
        let settings = self.settings.clone();
        spawn_bg(cx, move || jobs::BgMsg::LookupDone { seq, res: lookup::lookup(&settings, &mut probe, &repo_raw, &notes) });
        cx.notify();
    }

    pub fn start_ns_ai(&mut self, cx: &mut Context<Root>) {
        let Some(st) = (match self.modal.as_ref() { Some(Modal::Svc(s)) => Some(s.clone()), _ => None }) else { return };
        if !ai::is_configured(&self.settings) {
            if let Some(Modal::Svc(s)) = self.modal.as_mut() { s.need_setup = true; }
            cx.notify();
            return;
        }
        let path = uf::val_of(self, cx, &ik("path")).trim().to_string();
        let fallback_exe = uf::val_of(self, cx, &ik("exe")).trim().to_string();
        let cwd_v = uf::val_of(self, cx, &ik("cwd")).trim().to_string();
        let pth = if !path.is_empty() { path } else if !fallback_exe.is_empty() { fallback_exe } else { cwd_v };
        if pth.is_empty() {
            if let Some(Modal::Svc(s)) = self.modal.as_mut() {
                s.form_error = Some(ail_core::i18n::tr("请先填写本地路径或可执行文件，再让 AI 分析生成配置。").into());
            }
            cx.notify();
            return;
        }
        let notes = non_empty(uf::area_val(self, cx, &ik("aiNotes"))).or_else(|| non_empty(uf::area_val(self, cx, &ik("notes"))));
        let repo_hint = non_empty(uf::val_of(self, cx, &ik("repoUrl")));
        let settings = self.settings.clone();
        let existing = self.defs.clone();
        let paths = self.paths.clone();
        self.ns_seq += 1;
        let seq = self.ns_seq;
        if let Some(Modal::Svc(s)) = self.modal.as_mut() {
            s.ai_busy = true;
            s.need_setup = false;
            s.form_error = None;
        }
        let mode = if st.is_new { "create".to_string() } else { "edit".to_string() };
        let cur_def = if !st.is_new { Some(build_def(&st, &|k| uf::val_of(self, cx, k), &|k| uf::area_val(self, cx, k))) } else { None };
        let probe_cached = st.last_probe.clone();
        let mode2 = mode.clone();
        spawn_bg(cx, move || {
            let probe_val = match probe_cached {
                Some(p) if p.kind != "" || !p.exe.is_empty() => p,
                _ => match svcgen::probe(&pth, &existing, &paths) {
                    Ok(p) => p,
                    Err(_) => svcgen::probe_for_def(cur_def.as_ref().unwrap_or(&ServiceDef::default()), Some(&pth), &existing, &paths),
                },
            };
            let ctx = ai::AiPromptContext { mode: mode2.clone(), current: cur_def, values: None, extra_args: None, extra_env: None };
            let resp = ai::analyze(&settings, probe_val, existing, notes, repo_hint, ctx);
            jobs::BgMsg::AiSvcDone { seq, mode: mode2, id: None, resp }
        });
        cx.notify();
    }

    pub fn save_ns_service(&mut self, cx: &mut Context<Root>) {
        let Some(st) = (match self.modal.as_ref() { Some(Modal::Svc(s)) => Some(s.clone()), _ => None }) else { return };
        if st.busy { return; }
        let is_new = st.is_new;
        let schema_mode = st.schema_mode;
        let edit_id = st.edit_id.clone();

        let def_res: Result<ServiceDef, String> = if st.mode_json {
            let raw = uf::area_val(self, cx, &ik("raw"));
            match serde_json::from_str::<ServiceDef>(&raw) {
                Ok(d) => Ok(d),
                Err(e) => Err(ail_core::tf!("JSON 格式错误：{e}")),
            }
        } else {
            let d = build_def(&st, &|k| uf::val_of(self, cx, k), &|k| uf::area_val(self, cx, k));
            let repo_raw = uf::val_of(self, cx, &ik("repoUrl")).trim().to_string();
            if !repo_raw.is_empty() && normalize_repo_input(&repo_raw).is_none() {
                Err(repo_error_msg().to_string())
            } else if st.update_kind == "pypi" && uf::val_of(self, cx, &ik("pypiPackage")).trim().is_empty() {
                Err(ail_core::i18n::tr("更新方式选了 PyPI 时，请填写包名（如 open-webui）").to_string())
            } else if st.update_kind == "npm" && uf::val_of(self, cx, &ik("pypiPackage")).trim().is_empty() {
                Err(ail_core::i18n::tr("更新方式选了 npm 时，请填写包名（如 @deepseek-ai/dsh）").to_string())
            } else if st.update_kind != "none" && st.update_kind != "pypi" && st.update_kind != "npm" && normalize_repo_input(&repo_raw).is_none() {
                Err(ail_core::i18n::tr("更新方式选了 GitHub 时，请填写有效的 Git 仓库地址（owner/repo 或完整 GitHub 链接）").to_string())
            } else {
                let lu = uf::val_of(self, cx, &ik("logoUrl")).trim().to_string();
                if !lu.is_empty() && !(lu.starts_with("http://") || lu.starts_with("https://")) {
                    Err(ail_core::i18n::tr("图标地址 logoUrl 应为 http(s) 链接，留空则自动从仓库获取").to_string())
                } else {
                    Ok(d)
                }
            }
        };

        let mut def = match def_res {
            Ok(d) => d,
            Err(msg) => {
                if let Some(Modal::Svc(s)) = self.modal.as_mut() {
                    s.form_error = Some(msg.clone());
                    s.busy = false;
                }
                self.toast(msg, ToastLevel::Error, cx);
                cx.notify();
                return;
            }
        };
        if def.id.trim().is_empty() {
            if is_new {
                def.id = if schema_mode {
                    let existing_schemas = schemas::load_schemas(&self.paths);
                    svcgen::suggest_unique_id(&svcgen::slug(&def.name), &existing_schemas, &self.paths)
                } else {
                    svcgen::suggest_unique_id(&svcgen::slug(&def.name), &self.defs, &self.paths)
                };
            } else {
                def.id = edit_id.clone().unwrap_or_default();
            }
        }
        if let Some(Modal::Svc(s)) = self.modal.as_mut() {
            s.busy = true;
            s.form_error = None;
        }
        let existing = self.defs.clone();
        let paths = self.paths.clone();
        let last_probe = st.last_probe.clone();
        spawn_bg(cx, move || {
            let allow_id = if is_new { None } else { edit_id.as_deref() };
            if schema_mode {
                let existing_schemas = schemas::load_schemas(&paths);
                if let Some(err) = schemas::validate_schema_for_save(&mut def, &existing_schemas, allow_id) {
                    return jobs::BgMsg::SvcSaved { ok: false, id: None, message: err, warnings: Vec::new() };
                }
                let warnings = schemas::normalize_schema_for_save(&mut def, &existing_schemas);
                let id_save = def.id.clone();
                return match schemas::save_schema_definition(&def, &paths) {
                    Ok(()) => {
                        let verb = if is_new { ail_core::i18n::tr("已新增模板") } else { ail_core::i18n::tr("已保存模板修改") };
                        jobs::BgMsg::SvcSaved { ok: true, id: Some(id_save), message: format!("{verb}：{}", def.name), warnings }
                    }
                    Err(e) => jobs::BgMsg::SvcSaved { ok: false, id: None, message: e, warnings },
                };
            }
            if is_new {
                // 自定义新增：先按实例规则校验真实本机路径，再保存私有模板 + 模板实例。
                if let Some(err) = svcgen::validate_for_save(&mut def, &existing, None, &paths) {
                    return jobs::BgMsg::SvcSaved { ok: false, id: None, message: err, warnings: Vec::new() };
                }
                let warnings = svcgen::normalize_for_save(&mut def, last_probe.as_ref(), &existing);
                let id_save = def.id.clone();
                return match schemas::save_new_custom_service(&def, &paths) {
                    Ok(()) => jobs::BgMsg::SvcSaved { ok: true, id: Some(id_save), message: ail_core::tf!("已新增服务：{}", def.name), warnings },
                    Err(e) => jobs::BgMsg::SvcSaved { ok: false, id: None, message: e, warnings },
                };
            }
            // 旧版整份实例定义编辑（无模板引用）。
            if let Some(err) = svcgen::validate_for_save(&mut def, &existing, allow_id, &paths) {
                return jobs::BgMsg::SvcSaved { ok: false, id: None, message: err, warnings: Vec::new() };
            }
            let warnings = svcgen::normalize_for_save(&mut def, last_probe.as_ref(), &existing);
            let id_save = def.id.clone();
            match svcgen::save_service_definition(&id_save, &def, &paths) {
                Ok(()) => jobs::BgMsg::SvcSaved { ok: true, id: Some(id_save), message: ail_core::tf!("已保存服务修改：{}", def.name), warnings },
                Err(e) => jobs::BgMsg::SvcSaved { ok: false, id: None, message: e, warnings },
            }
        });
        cx.notify();
    }
}

// =========================================================================
// 后台回调（由 jobs::drain_bg 调）
// =========================================================================

pub fn on_probe_done(root: &mut Root, seq: u64, _path: &str, res: Result<svcgen::ServiceProbeResult, String>, window: &mut Window, cx: &mut Context<Root>) {
    if seq != root.ns_seq { return; }
    if !matches!(root.modal, Some(Modal::Svc(_))) { return; }
    if let Some(Modal::Svc(st)) = root.modal.as_mut() { st.probe_busy = false; }
    match res {
        Err(e) => {
            if let Some(Modal::Svc(st)) = root.modal.as_mut() {
                st.probe_hint.clear();
                st.form_error = Some(ail_core::tf!("路径解析失败：{e}"));
            }
            cx.notify();
        }
        Ok(p) => {
            let hint = build_probe_hint(&p);
            let repo = p.repo_url.clone();
            let is_new = root.modal.as_ref().and_then(|m| match m { Modal::Svc(s) => Some(s.is_new), _ => None }).unwrap_or(true);
            if is_new && !p.id.is_empty() {
                let uniq = svcgen::suggest_unique_id(&p.id, &root.defs, &root.paths);
                uf::set_input(root, &ik("id"), &uniq, window, cx);
            }
            if !p.name.is_empty() { uf::set_input(root, &ik("name"), &p.name, window, cx); }
            if !p.icon.is_empty() { uf::set_input(root, &ik("icon"), &p.icon, window, cx); }
            if !p.cwd.is_empty() { uf::set_input(root, &ik("cwd"), &p.cwd, window, cx); }
            uf::set_input(root, &ik("exe"), &p.exe, window, cx);
            uf::set_area(root, &ik("argsText"), &p.args.join("\n"), window, cx);
            if let Some(ver) = &p.version {
                if !ver.trim().is_empty() {
                    let cur_cv = uf::val_of(root, cx, &ik("currentVersion"));
                    if cur_cv.trim().is_empty() {
                        uf::set_input(root, &ik("currentVersion"), ver.trim(), window, cx);
                    }
                    if let Some(Modal::Svc(s)) = root.modal.as_mut() {
                        s.cur_version_detected = ver.clone();
                    }
                }
            }
            if let Some(r) = &repo {
                if uf::val_of(root, cx, &ik("repoUrl")).trim().is_empty() {
                    uf::set_input(root, &ik("repoUrl"), r, window, cx);
                }
            }
            if let Some(Modal::Svc(st)) = root.modal.as_mut() {
                st.probe_hint = hint;
                st.candidates = p.candidates.clone();
                st.last_probe = Some(p);
                st.form_error = None;
            }
            // 解析后自动做仓库在线查询，补齐图标与最新版本元信息
            root.start_ns_lookup(cx);
        }
    }
}

fn build_probe_hint(p: &svcgen::ServiceProbeResult) -> String {
    let mut s = ail_core::tf!("已解析（类型 {}）：{}", p.kind, p.name);
    if let Some(v) = &p.version { s.push_str(&ail_core::tf!(" · 版本 {v}")); }
    if !p.exe.is_empty() { s.push_str(&ail_core::tf!(" · 入口 {}", p.exe)); }
    if !p.args.is_empty() { s.push_str(&ail_core::tf!("（{} 个默认参数）", p.args.len())); }
    if let Some(h) = &p.hint { if !h.is_empty() { s.push_str(&format!("\n{h}")); } }
    s
}

pub fn on_lookup_done(root: &mut Root, seq: u64, res: lookup::OnlineLookupResult, window: &mut Window, cx: &mut Context<Root>) {
    if seq != root.ns_seq { return; }
    if !matches!(root.modal, Some(Modal::Svc(_))) { return; }
    if let Some(Modal::Svc(st)) = root.modal.as_mut() {
        st.lookup_busy = false;
        st.online = Some(res.clone());
    }
    if let Some(logo) = &res.logo_url {
        if !logo.is_empty() { uf::set_input(root, &ik("logoUrl"), logo, window, cx); }
    }
    if let Some(repo) = &res.repo {
        uf::set_input(root, &ik("repoUrl"), repo, window, cx);
        // 在线仓库命中后若 update.kind 还是 none，自动切成 github-release（若还没选）
        if let Some(Modal::Svc(s)) = root.modal.as_mut() {
            if s.update_kind == "none" { s.update_kind = "github-release".to_string(); }
        }
    }
    if let Some(hp) = &res.homepage {
        if !hp.is_empty() && uf::val_of(root, cx, &ik("web")).trim().is_empty() {
            uf::set_input(root, &ik("web"), hp, window, cx);
        }
    }
    if res.ok {
        root.toast(if let Some(r) = &res.repo { ail_core::tf!("已找到仓库 {r}，补全图标与版本信息") } else { ail_core::i18n::tr("仓库查询完成").to_string() }, ToastLevel::Ok, cx);
    }
    cx.notify();
}

pub fn on_ai_done(root: &mut Root, seq: u64, _mode: &str, resp: ai::AiAnalyzeResponse, window: &mut Window, cx: &mut Context<Root>) {
    if seq != root.ns_seq { return; }
    if !matches!(root.modal, Some(Modal::Svc(_))) { return; }
    if let Some(Modal::Svc(st)) = root.modal.as_mut() {
        st.ai_busy = false;
        if !resp.ok {
            if resp.code.as_deref() == Some("ai_not_configured") {
                st.need_setup = true;
            } else {
                st.form_error = Some(resp.message.clone().unwrap_or_else(|| ail_core::i18n::tr("AI 生成失败，请检查接口地址、模型与网络。").into()));
            }
            cx.notify();
            return;
        }
    }
    let Some(mut m) = resp.service.clone() else {
        if let Some(Modal::Svc(st)) = root.modal.as_mut() {
            st.form_error = Some(resp.message.unwrap_or_else(|| ail_core::i18n::tr("AI 返回成功，但没有给出有效的服务 JSON，请重试。").into()));
        }
        cx.notify();
        return;
    };
    let prev_raw = root.modal.as_ref().and_then(|mm| match mm { Modal::Svc(s) => s.raw_def.clone(), _ => None });
    if let Some(prev) = &prev_raw {
        if m.update.is_none() { m.update = prev.update.clone(); }
        if m.config_files.is_none() { m.config_files = prev.config_files.clone(); }
        if m.processes.len() < prev.processes.len() {
            for p in prev.processes.iter().skip(m.processes.len()) { m.processes.push(p.clone()); }
        }
        if m.accent_mode.is_none() { m.accent_mode = prev.accent_mode.clone(); }
    }
    let mut summary = resp.summary.clone().or(resp.message.clone()).unwrap_or_default();
    let prev_fields: Vec<FieldSpec> = root.modal.as_ref().and_then(|mm| match mm { Modal::Svc(s) => Some(s.field_rows.iter().map(|(_, f)| f.clone()).collect()), _ => None }).unwrap_or_default();
    if prev_fields.len() > m.fields.len() && !prev_fields.is_empty() {
        // 保留 AI 未提及的原有参数
        let keys: std::collections::HashSet<String> = m.fields.iter().map(|f| f.key.clone()).collect();
        for f in prev_fields { if !keys.contains(&f.key) { m.fields.push(f); } }
    }
    if let Some(vals) = &resp.values {
        for f in m.fields.iter_mut() {
            if let Some(v) = vals.get(&f.key) { f.default = Some(v.clone()); }
        }
    }
    if !resp.warnings.is_empty() { summary.push_str(&ail_core::tf!("\n提示：{}", resp.warnings.join("；"))); }
    let is_new = root.modal.as_ref().and_then(|mm| match mm { Modal::Svc(s) => Some(s.is_new), _ => None }).unwrap_or(true);
    let path_hint = if is_new { uf::val_of(root, cx, &ik("path")) } else { String::new() };
    if !is_new {
        if let Some(eid) = root.modal.as_ref().and_then(|mm| match mm { Modal::Svc(s) => s.edit_id.clone(), _ => None }) {
            m.id = eid;
        }
    }
    populate_form(root, &m, &path_hint, window, cx);
    if let Some(Modal::Svc(st)) = root.modal.as_mut() {
        st.raw_def = Some(m.clone());
        st.ai_summary = summary;
        st.warnings = resp.warnings.clone();
        if let Some(onl) = resp.online.clone() { st.online = Some(onl); }
        st.form_error = None;
    }
    root.toast(if is_new { ail_core::i18n::tr("AI 已生成配置，确认后点保存") } else { ail_core::i18n::tr("AI 已完善当前配置，确认后点保存") }, ToastLevel::Ok, cx);
    cx.notify();
}

// =========================================================================
// 弹窗渲染
// =========================================================================

pub fn render(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    st: SvcModalState,
    w: f32,
    h: f32,
) -> AnyElement {
    if !st.inputs_loaded {
        let default_def = st.raw_def.clone().unwrap_or_else(|| ServiceDef {
            icon: "cube".into(),
            status: Some(StatusSpec { kind: "none".into(), port: 0, process_name: None, cmd_match: None }),
            accent_mode: Some("auto".into()),
            ..Default::default()
        });
        populate_form(root, &default_def, "", window, cx);
        if st.is_new {
            uf::set_input(root, &ik("id"), "", window, cx);
            uf::set_input(root, &ik("name"), "", window, cx);
            uf::set_input(root, &ik("order"), &((root.defs.iter().map(|d| d.order as i64).max().unwrap_or(0) + 10).to_string()), window, cx);
        }
    }
    let st = root.modal.as_ref().and_then(|m| match m { Modal::Svc(s) => Some(s.clone()), _ => None }).unwrap_or(st);

    let head = uf::modal_head(
        pal,
        if st.schema_mode {
            if st.is_new { ail_core::i18n::tr("新建服务模板（Schema）") } else { ail_core::i18n::tr("编辑服务模板（Schema）") }
        } else if st.is_new { ail_core::i18n::tr("自定义新增服务") } else { ail_core::i18n::tr("编辑服务（旧版实例定义）") },
        if st.schema_mode {
            if st.is_new {
                ail_core::i18n::tr("模板定义可复用的默认值（图标、仓库、基本信息、字段说明）；保存后出现在「新增服务」模板列表，不会直接出现在侧边栏")
            } else {
                ail_core::i18n::tr("改动会应用到所有引用这个模板的服务；本机路径、可执行文件与用户参数值请在「编辑参数」里修改")
            }
        } else if st.is_new {
            ail_core::i18n::tr("必填项：服务 ID、显示名称、可执行文件；保存后同时生成一份私有模板与当前用户的服务实例")
        } else {
            ail_core::i18n::tr("带「必填」标记的字段必须填写；其余按需修改，保存后立即热刷新")
        },
        "ns-close-x",
        owner,
    );

    let mut body = div()
        .id("ns-scroll-body")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scrollbar()
        .px(px(26.0))
        .py(px(14.0));

    // 模式切换 + AI 操作条
    let mode_bar = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .mb(px(14.0))
        .px(px(12.0))
        .py(px(8.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().mr(px(2.0)).text_size(px(12.0)).text_color(pal.on_surface_dim).whitespace_nowrap().child(ail_core::i18n::tr("编辑方式")))
                .child(widgets::btn_id(pal, "ns-mode-form", if !st.mode_json { BtnKind::Tonal } else { BtnKind::Outlined }, Some("tune"), ail_core::i18n::tr("表单"), true, true, {
                    let ow = owner.clone();
                    move |_ev, w, cx| {
                        ow.update(cx, |r, rcx| {
                            if let Some(Modal::Svc(s)) = r.modal.as_ref() {
                                if s.mode_json {
                                    // JSON -> 表单
                                    let raw = uf::area_val(r, rcx, &ik("raw"));
                                    match serde_json::from_str::<ServiceDef>(&raw) {
                                        Ok(d) => {
                                            let pth = uf::val_of(r, rcx, &ik("path"));
                                            populate_form(r, &d, &pth, w, rcx);
                                            if let Some(Modal::Svc(s)) = r.modal.as_mut() {
                                                s.raw_def = Some(d);
                                                s.mode_json = false;
                                                s.form_error = None;
                                            }
                                        }
                                        Err(e) => {
                                            r.toast(ail_core::tf!("JSON 解析失败，仍保留在 JSON 模式：{e}"), ToastLevel::Error, rcx);
                                        }
                                    }
                                }
                            }
                            rcx.notify();
                        }).ok();
                    }
                }))
                .child(widgets::btn_id(pal, "ns-mode-json", if st.mode_json { BtnKind::Tonal } else { BtnKind::Outlined }, Some("code"), "JSON", true, true, {
                    let ow = owner.clone();
                    move |_ev, w, cx| {
                        ow.update(cx, |r, rcx| {
                            let def_opt = if let Some(Modal::Svc(s)) = r.modal.as_ref() {
                                if !s.mode_json {
                                    let s = s.clone();
                                    Some(build_def(&s, &|k| uf::val_of(r, rcx, k), &|k| uf::area_val(r, rcx, k)))
                                } else { None }
                            } else { None };
                            if let Some(d) = def_opt {
                                if let Ok(js) = serde_json::to_string_pretty(&d) {
                                    put_area(r, &ik("raw"), &js, w, rcx);
                                }
                                if let Some(Modal::Svc(s)) = r.modal.as_mut() {
                                    s.mode_json = true;
                                    s.form_error = None;
                                }
                            }
                            rcx.notify();
                        }).ok();
                    }
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(widgets::btn_id(
                    pal, "ns-ai-run", BtnKind::Tonal, Some("spark"),
                    if st.ai_busy { ail_core::i18n::tr("AI 正在思考…") } else if st.schema_mode { if st.is_new { ail_core::i18n::tr("AI 生成模板") } else { ail_core::i18n::tr("AI 完善模板") } } else if st.is_new { ail_core::i18n::tr("AI 生成配置") } else { ail_core::i18n::tr("AI 完善配置") },
                    true, !st.ai_busy,
                    {
                        let ow = owner.clone();
                        move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.start_ns_ai(rcx)).ok(); }
                    },
                )),
        );
    body = body.child(mode_bar);

    if st.need_setup {
        body = body.child(
            div().mb(px(12.0))
                .child(uf::alert(pal, "info", ail_core::i18n::tr("尚未配置 AI 节点"), ail_core::i18n::tr("请先填写接口地址与模型名称；保存设置后回到这里点击「AI 生成配置」即可。")))
                .child(
                    div().mt(px(6.0)).child(widgets::btn_id(pal, "ns-ai-setup", BtnKind::Tonal, Some("spark"), ail_core::i18n::tr("去设置里配置 AI"), true, true, {
                        let ow = owner.clone();
                        move |_ev, _w, cx| { ow.update(cx, |r, rcx| { r.modal = None; r.open_settings_tab("ai", rcx); }).ok(); }
                    })),
                ),
        );
    }
    if let Some(err) = &st.form_error {
        body = body.child(div().mb(px(12.0)).child(uf::alert(pal, "err", ail_core::i18n::tr("保存 / 校验未通过"), err)));
    }
    if !st.warnings.is_empty() {
        body = body.child(div().mb(px(12.0)).child(uf::alert(pal, "info", &ail_core::tf!("规范化提示（{} 条）", st.warnings.len()), &st.warnings.join("\n"))));
    }
    if !st.ai_summary.is_empty() {
        body = body.child(div().mb(px(12.0)).child(uf::alert(pal, "ok", ail_core::i18n::tr("AI 分析结果"), &st.ai_summary)));
    }

    if st.mode_json {
        let ent = uf::area_ent(root, &ik("raw"), window, cx, "{}", "");
        body = body.child(field_shell(pal, ail_core::i18n::tr("模板定义 JSON"), ail_core::i18n::tr("高级模式 · 以 JSON 内容为准"), false, uf::render_area(pal, &ent, (h - 300.0).max(240.0), true), Some(ail_core::i18n::tr("适合批量粘贴或手写完整模板；切回「表单」会先校验 JSON。"))));
    } else {
        body = body.child(render_form(root, pal, owner, window, cx, &st));
    }

    let cancel_disabled = st.busy;
    let foot = uf::modal_foot(
        pal,
        vec![
            div().flex_1().text_size(px(12.0)).text_color(pal.on_surface_dim).child(if st.schema_mode { ail_core::i18n::tr("模板只保存通用默认值 · 用户可以再通过「编辑参数」覆盖本机路径与参数") } else { ail_core::i18n::tr("带「必填」标记的字段必须填写 · 保存后自动热刷新") }).into_any_element(),
            widgets::btn_id(pal, "ns-cancel", BtnKind::Outlined, None, ail_core::i18n::tr("取消"), false, !cancel_disabled, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
            }).into_any_element(),
            widgets::btn_id(pal, "ns-save", BtnKind::Filled, Some("check"), if st.busy { ail_core::i18n::tr("正在校验并保存…") } else if st.schema_mode { ail_core::i18n::tr("保存模板") } else { ail_core::i18n::tr("保存服务") }, false, !st.busy, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.save_ns_service(rcx)).ok(); }
            }).into_any_element(),
        ],
    );

    uf::modal_shell_plain(pal, "m-svc", w, h, head, body.into_any_element(), Some(foot), owner.clone())
}

/// 「新增服务」第一步：从已支持的模板（Schema）中选一个，或自定义新增 / 新建空白模板。
pub fn render_pick_schema(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    w: f32,
    h: f32,
) -> AnyElement {
    let all_list = schemas::load_schemas(&root.paths);
    let search_ent = uf::input_ent(root, "pick:search", window, cx, "", ail_core::i18n::tr("搜索模板名称 / ID / 说明 / 仓库…"), false);
    if root.pick_fresh {
        let e = search_ent.clone();
        e.update(cx, |s, scx| s.set_value(String::new(), window, scx));
        root.pick_fresh = false;
    }
    if root.pick_sub.is_none() {
        let sub = cx.observe(&search_ent, |_root, _ent, cx| { cx.notify(); });
        root.pick_sub = Some(sub);
    }
    let query = uf::val_of(root, cx, "pick:search").trim().to_lowercase();
    let list: Vec<ail_core::models::ServiceDef> = if query.is_empty() {
        all_list.clone()
    } else {
        all_list
            .iter()
            .filter(|s| {
                let mut hay = format!(
                    "{} {} {} {} {}",
                    s.id,
                    s.name,
                    s.subtitle.clone().unwrap_or_default(),
                    s.notes.clone().unwrap_or_default(),
                    s.deploy.as_ref().and_then(|d| d.repo.clone()).or_else(|| s.update.as_ref().and_then(|u| u.repo.clone())).unwrap_or_default()
                );
                hay.push(' ');
                hay.push_str(&s.fields.iter().map(|f| f.label.clone()).collect::<Vec<_>>().join(" "));
                hay.to_lowercase().contains(&query)
            })
            .cloned()
            .collect()
    };
    let head = uf::modal_head(
        pal,
        ail_core::i18n::tr("新增服务"),
        ail_core::i18n::tr("先选一个已支持的服务模板（Schema），创建后可在版本弹窗一键克隆部署；本机路径和参数也可在「编辑参数」里调整，模板本身不会直接出现在侧边栏"),
        "pick-close",
        owner,
    );
    let mut body = div()
        .id("pick-schema-body")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scrollbar()
        .px(px(22.0))
        .py(px(16.0))
        .flex()
        .flex_col();

    body = body.child(
        div()
            .w_full()
            .min_w(px(0.0))
            .mb(px(12.0))
            .px(px(14.0))
            .py(px(10.0))
            .radius(tokens::R_M)
            .bg(tokens::mix(pal.p, pal.surface_1, 8.0))
            .border_1()
            .border_color(tokens::mix(pal.p, pal.outline_var, 16.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(icons::icon("layers", 18.0, pal.p))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(pal.on_surface_var)
                    .child(ail_core::i18n::tr("模板（Schema）是软件类型的通用蓝图：图标、Git 仓库、字段定义与默认值。选模板只会生成属于你的服务实例；支持自动部署的模板（如 PanSou）在本机尚未部署时，版本弹窗直接点「安装」即可自动克隆到程序目录并完成部署。本机安装路径、可执行文件和参数值不会污染模板。")),
            ),
    );
    body = body.child(
        div()
            .w_full()
            .min_w(px(0.0))
            .mb(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_none().child(icons::icon("search", 16.0, pal.on_surface_dim)))
            .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, &search_ent, false, 36.0, true)))
            .child(widgets::btn_id(pal, "pick-refresh-templates", BtnKind::Outlined, Some("refresh"), if root.syncing_templates { ail_core::i18n::tr("拉取中…") } else { ail_core::i18n::tr("刷新模板与图标") }, true, !root.syncing_templates, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.start_template_sync(true, false, rcx)).ok(); }
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .child(ail_core::tf!("{} / {} 个模板", list.len(), all_list.len())),
            ),
    );

    let tsm = &root.template_sync_msg;
    if !tsm.1.is_empty() {
        let col_t = match tsm.0.as_str() { "ok" => pal.ok, "err" => pal.err, _ => pal.p };
        let mut tbox = div().w_full().mb(px(12.0)).flex().flex_col().gap(px(2.0));
        for line in tsm.1.lines() {
            tbox = tbox.child(div().text_size(px(11.5)).text_color(col_t).child(line.to_string()));
        }
        if root.template_sync_total > 0 {
            let frac = (root.template_sync_done as f32 / root.template_sync_total as f32).clamp(0.0, 1.0);
            tbox = tbox.child(
                div()
                    .mt(px(5.0))
                    .w_full()
                    .h(px(5.0))
                    .rounded(px(99.0))
                    .bg(pal.surface_2)
                    .overflow_hidden()
                    .child(
                        div()
                            .w(arc_gpui::gpui_kit::Length::Definite(arc_gpui::gpui_kit::DefiniteLength::Fraction(frac)))
                            .h_full()
                            .rounded(px(99.0))
                            .bg(pal.p),
                    ),
            );
        }
        body = body.child(tbox);
    }
    if all_list.is_empty() {
        body = body.child(
            div()
                .w_full()
                .py(px(40.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(pal.on_surface_dim)
                .child(if root.syncing_templates {
                    ail_core::i18n::tr("正在从 GitHub 拉取模板与图标，请稍候…").to_string()
                } else {
                    ail_core::i18n::tr("还没有可用模板：点「刷新模板与图标」从 GitHub 拉取，或新建空白模板 / 自定义新增。").to_string()
                }),
        );
    } else if list.is_empty() {
        body = body.child(
            div()
                .w_full()
                .py(px(40.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(pal.on_surface_dim)
                .child(ail_core::tf!("没有匹配「{}」的模板，换个关键词试试。", query)),
        );
    } else {
        let card_w = ((w - 72.0) / 2.0).max(240.0);
        let mut grid = div().w_full().flex().flex_wrap().gap(px(12.0));
        for s in &list {
            let sid = s.id.clone();
            let logo = root.logo_path(&s.id, s);
            let accent = pal.p;
            let repo = s.update.as_ref().and_then(|u| u.repo.clone()).or_else(|| s.update.as_ref().and_then(|u| u.package.clone()));
            let mut card = div()
                .id(SharedString::from(format!("pick-schema-{sid}")))
                .w(px(card_w))
                .min_w(px(0.0))
                .min_h(px(150.0))
                .p(px(14.0))
                .radius(tokens::R_M)
                .bg(pal.surface_1)
                .border_1()
                .border_color(pal.outline_var)
                .cursor_pointer()
                // 只拦截鼠标点击，不拦截滚轮：鼠标停在卡片上也能继续滚动列表。
                .block_mouse_except_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .hover(|st| st.bg(tokens::mix(pal.p, pal.surface_1, 8.0)).border_color(tokens::mix(pal.p, pal.outline_var, 42.0)))
                .on_click({
                    let ow = owner.clone();
                    let sid2 = sid.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.instantiate_schema(&sid2, rcx)).ok();
                    }
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(uf::svc_glyph(pal, logo.as_deref(), s.icon_or_default(), 38.0, 20.0, accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(div().text_size(px(14.5)).font_weight(FontWeight::BOLD).text_color(pal.on_surface).child(s.name.clone()))
                                .child(div().mt(px(1.0)).text_size(px(11.5)).text_color(pal.on_surface_dim).child(s.subtitle.clone().unwrap_or_else(|| ail_core::i18n::tr("服务模板").into()))),
                        )
                        .child(div().flex_none().px(px(8.0)).py(px(2.0)).radius(99.0).bg(tokens::mix(pal.p, pal.surface_1, 14.0)).text_size(px(10.5)).text_color(pal.p).font_weight(FontWeight::SEMIBOLD).child(ail_core::tf!("{} 个参数", s.fields.len()))),
                );
            if let Some(r) = repo {
                card = card.child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(11.0))
                        .text_color(pal.on_surface_dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(r),
                );
            }
            let notes = s.notes.clone().unwrap_or_default();
            let short: String = if notes.chars().count() > 66 { format!("{}…", notes.chars().take(66).collect::<String>()) } else { notes };
            card = card.child(div().flex_1().text_size(px(11.5)).line_height(px(17.0)).text_color(pal.on_surface_var).child(short));
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().flex().items_center().gap(px(6.0)).child(div().flex_none().px(px(6.0)).py(px(1.0)).radius(99.0).bg(tokens::mix(pal.p, pal.surface_1, 12.0)).text_size(px(9.5)).text_color(pal.p).font_weight(FontWeight::SEMIBOLD).child(if schemas::is_official_schema_id(&sid) { ail_core::i18n::tr("官方") } else { ail_core::i18n::tr("自定义") })).child(div().font_family(tokens::MONO).text_size(px(10.5)).text_color(pal.on_surface_dim).child(format!("{} · {}", sid, { let u = root.update_mgr.get(&sid); s.template_version(u.current.as_deref().or(u.latest.as_deref())) }))))
                    .child(div().flex().items_center().gap(px(4.0)).text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.p).child(ail_core::i18n::tr("使用此模板")).child(icons::icon("chevron", 13.0, pal.p))),
            );
            grid = grid.child(card);
        }
        body = body.child(grid);
    }

    let foot_btns = vec![
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(widgets::btn_id(pal, "pick-new-template", BtnKind::Outlined, Some("plus"), ail_core::i18n::tr("新建空白模板"), true, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.open_new_schema_modal(rcx)).ok(); }
            }))
            .child(widgets::btn_id(pal, "pick-custom", BtnKind::Outlined, Some("tune"), ail_core::i18n::tr("自定义新增"), true, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.open_new_custom_service_modal(rcx)).ok(); }
            }))
            .into_any_element(),
        widgets::btn_id(pal, "pick-cancel", BtnKind::Text, None, ail_core::i18n::tr("取消"), true, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.close_modal(rcx)).ok(); }
        }).into_any_element(),
    ];
    uf::modal_shell(pal, "m-pick-schema", w, h, head, body.into_any_element(), Some(uf::modal_foot(pal, foot_btns)), owner.clone())
}

fn render_form(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    st: &SvcModalState,
) -> AnyElement {
    let mut col = div().w_full();

    // ================= 01 快速导入（仅自定义新增 / 旧版服务编辑；模板编辑不写本机路径） =================
    if !st.schema_mode {
    let path_ent = uf::input_ent(root, &ik("path"), window, cx, "", ail_core::i18n::tr("选择或粘贴 exe / 目录路径"), false);
    let path_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, &path_ent, true, 36.0, true)))
        .child(widgets::btn_id(pal, "ns-browse-exe", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("选程序"), true, true, {
            let ow = owner.clone();
            let key = ik("path");
            move |_ev, w, cx| {
                let key = key.clone();
                ow.update(cx, |r, rcx| r.pick_service_path_async(key, false, ail_core::i18n::tr("选择服务可执行文件"), w, rcx)).ok();
            }
        }))
        .child(widgets::btn_id(pal, "ns-browse-dir", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("选目录"), true, true, {
            let ow = owner.clone();
            let key = ik("path");
            move |_ev, w, cx| {
                let key = key.clone();
                ow.update(cx, |r, rcx| r.pick_service_path_async(key, true, ail_core::i18n::tr("选择服务所在目录"), w, rcx)).ok();
            }
        }))
        .child(widgets::btn_id(pal, "ns-parse", BtnKind::Tonal, Some("search"), if st.probe_busy { ail_core::i18n::tr("识别中…") } else { ail_core::i18n::tr("自动识别") }, true, !st.probe_busy, {
            let pe = path_ent.clone();
            let ow = owner.clone();
            move |_ev, w, cx| {
                let p = pe.read(cx).value().to_string();
                ow.update(cx, |r, rcx| r.start_ns_probe(&p, w, rcx)).ok();
            }
        }));

    let mut sec1 = section_card(pal, "01", ail_core::i18n::tr("快速导入"), ail_core::i18n::tr("从本地程序或目录自动填表；不是必填项，可直接跳到「基本信息」手动填写。"));
    sec1 = sec1.child(field_shell(
        pal,
        ail_core::i18n::tr("本地程序或目录"),
        ail_core::i18n::tr("快捷入口"),
        false,
        path_row.into_any_element(),
        Some(ail_core::i18n::tr("点「自动识别」只会读取所选路径，自动填入名称、图标、启动参数、工作目录与 GitHub 仓库；不会启动服务。")),
    ));
    if !st.probe_hint.is_empty() {
        sec1 = sec1.child(
            div()
                .w_full()
                .mb(px(10.0))
                .px(px(11.0))
                .py(px(9.0))
                .radius(9.0)
                .bg(tokens::mix(pal.p, pal.surface_1, 12.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(pal.on_surface_var)
                .child(st.probe_hint.clone()),
        );
    }
    if !st.candidates.is_empty() {
        let mut cand_box = div().w_full().child(div().text_size(px(12.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("识别到多个可执行入口，点击选用：")));
        let mut cr = div().mt(px(7.0)).flex().flex_wrap().gap(px(6.0));
        for (i, c) in st.candidates.iter().take(16).enumerate() {
            let label = format!("{}（{}）", c.label, c.kind);
            let exe_s = c.exe.clone();
            let cwd_s = c.cwd.clone();
            let args_s = c.args.join("\n");
            cr = cr.child(widgets::btn_id(pal, format!("ns-cand-{i}"), BtnKind::Outlined, None, label, true, true, {
                let ow = owner.clone();
                move |_ev, w, cx| {
                    ow.update(cx, |r, rcx| {
                        uf::set_input(r, &ik("exe"), &exe_s, w, rcx);
                        uf::set_input(r, &ik("cwd"), &cwd_s, w, rcx);
                        uf::set_area(r, &ik("argsText"), &args_s, w, rcx);
                        r.toast(ail_core::i18n::tr("已切换可执行入口"), ToastLevel::Info, rcx);
                    }).ok();
                }
            }));
        }
        sec1 = sec1.child(cand_box.child(cr));
    }
    col = col.child(sec1);
    }

    // ================= 02 基本信息 =================
    let id_ent = uf::input_ent(root, &ik("id"), window, cx, "", ail_core::i18n::tr("唯一标识，如 my-service"), false);
    let name_ent = uf::input_ent(root, &ik("name"), window, cx, "", ail_core::i18n::tr("显示名称"), false);
    let sub_ent = uf::input_ent(root, &ik("subtitle"), window, cx, "", ail_core::i18n::tr("副标题，如 本地 LLM 推理服务"), false);
    let icon_ent = uf::input_ent(root, &ik("icon"), window, cx, "cube", "cube", false);
    let accent_ent = uf::input_ent(root, &ik("accent"), window, cx, "", ail_core::i18n::tr("留空 = 自动取图标色；#6750A4"), false);
    let order_ent = uf::input_ent(root, &ik("order"), window, cx, "", ail_core::i18n::tr("排序权重"), false);
    let minor_ent = uf::input_ent(root, &ik("templateMinor"), window, cx, "1", "1", false);
    let template_ver_preview = {
        let base_ver = st.edit_id.as_deref().map(|eid| {
            let u = root.update_mgr.get(eid);
            u.current.clone().or(u.latest.clone())
        }).flatten();
        st.raw_def.as_ref().map(|d| d.template_version(base_ver.as_deref())).unwrap_or_else(|| "v1.0.0.1".into())
    };
    let logo_ent = uf::input_ent(root, &ik("logoUrl"), window, cx, "", ail_core::i18n::tr("https://…/logo.png，留空自动获取"), false);
    let web_ent = uf::input_ent(root, &ik("web"), window, cx, "", "http://127.0.0.1:8080", false);

    let mut sec_b = section_card(pal, "02", ail_core::i18n::tr("基本信息（模板默认值）"), ail_core::i18n::tr("用于服务列表、详情页和版本更新的通用显示信息；具体实例可在「编辑参数」里覆盖本机路径与网页地址。"));
    let id_label = if st.schema_mode { ail_core::i18n::tr("模板 ID") } else { ail_core::i18n::tr("服务 ID") };
    let id_hint = if st.is_new {
        if st.schema_mode { ail_core::i18n::tr("模板文件名，只能用小写字母、数字、- 和 _，最多 48 字符；服务实例会引用它。") } else { ail_core::i18n::tr("保存为服务配置文件名；只能用小写字母、数字、- 和 _，最多 48 字符。") }
    } else if st.schema_mode { ail_core::i18n::tr("模板唯一标识，编辑时不可修改；引用它的服务实例通过此 ID 关联。") } else { ail_core::i18n::tr("服务唯一标识，编辑时不可修改。") };
    sec_b = sec_b.child(grid2(
        field_shell(pal, id_label, "id", true, uf::render_input(pal, &id_ent, true, 36.0, st.is_new), Some(id_hint)),
        field_shell(pal, ail_core::i18n::tr("显示名称"), "name", true, uf::render_input(pal, &name_ent, false, 36.0, true), Some(ail_core::i18n::tr("显示在侧边栏、详情页标题与通知中，最多 80 个字符。"))),
    ));
    sec_b = sec_b.child(grid2(
        field_shell(pal, ail_core::i18n::tr("副标题"), "subtitle", false, uf::render_input(pal, &sub_ent, false, 36.0, true), Some(ail_core::i18n::tr("一句话说明，例如「本地 LLM 推理服务」。"))),
        field_shell(pal, ail_core::i18n::tr("图标名称"), "icon", false, uf::render_input(pal, &icon_ent, st.schema_mode, 36.0, true), Some(if st.schema_mode { ail_core::i18n::tr("无在线图标时使用的内置图标，如 cube / bolt / chat / cloud。") } else { ail_core::i18n::tr("由模板决定；如需修改请在自定义模板的「编辑模板」中调整。") })),
    ));
    sec_b = sec_b.child(grid2(
        field_shell(pal, ail_core::i18n::tr("主题色"), "accent", false, uf::render_input(pal, &accent_ent, st.schema_mode, 36.0, true), Some(if st.schema_mode { ail_core::i18n::tr("十六进制颜色（如 #6750A4）；留空自动从图标提取。") } else { ail_core::i18n::tr("由模板决定；如需修改请在自定义模板的「编辑模板」中调整。") })),
        field_shell(pal, if st.schema_mode { ail_core::i18n::tr("模板排序") } else { ail_core::i18n::tr("排序权重") }, "order", false, uf::render_input(pal, &order_ent, true, 36.0, true), Some(if st.schema_mode { ail_core::i18n::tr("模板列表里的展示顺序，数字越小越靠前。") } else { ail_core::i18n::tr("数字越小越靠前；留空保持当前顺序。") })),
    ));
    let minor_hint = ail_core::tf!("模板版本 = 映射服务版本 + 小版本，例如 {}；官方模板随仓库更新，自定义模板可自行调整小版本。", template_ver_preview.as_str());
    sec_b = sec_b.child(grid2(
        field_shell(pal, ail_core::i18n::tr("模板小版本"), "templateMinor", false, uf::render_input(pal, &minor_ent, st.schema_mode, 36.0, true), Some(minor_hint.as_str())),
        field_shell(pal, ail_core::i18n::tr("当前模板版本"), "templateVersion", false, div().w_full().h(px(36.0)).flex().items_center().px(px(11.0)).radius(tokens::R_S).bg(pal.surface_2).border_1().border_color(pal.outline_var).text_size(px(12.5)).text_color(pal.p).child(template_ver_preview).into_any_element(), Some(ail_core::i18n::tr("只读：由服务版本 + 模板小版本自动生成。"))),
    ));
    sec_b = sec_b.child(grid2(
        field_shell(pal, ail_core::i18n::tr("在线图标地址"), "logoUrl", false, uf::render_input(pal, &logo_ent, st.schema_mode, 36.0, true), Some(if st.schema_mode { ail_core::i18n::tr("图片 URL，留空时自动从仓库读取。") } else { ail_core::i18n::tr("由模板决定；如需修改请在自定义模板的「编辑模板」中调整。") })),
        field_shell(pal, ail_core::i18n::tr("网页地址"), "web", false, uf::render_input(pal, &web_ent, true, 36.0, true), Some(ail_core::i18n::tr("服务启动后「打开」按钮跳转的地址，可留空。"))),
    ));
    col = col.child(sec_b);

    // ================= 03 启动配置 =================
    let cwd_ent = uf::input_ent(root, &ik("cwd"), window, cx, "", ail_core::i18n::tr("工作目录（留空自动取可执行文件所在目录）"), false);
    let exe_ent = uf::input_ent(root, &ik("exe"), window, cx, "", ail_core::i18n::tr("可执行文件路径"), false);
    let args_ent = uf::area_ent(root, &ik("argsText"), window, cx, "", ail_core::i18n::tr("每行一个启动参数，如 --port=8080"));
    let env_ent = uf::area_ent(root, &ik("envText"), window, cx, "", ail_core::i18n::tr("每行 KEY=VALUE"));
    let mut sec_l = section_card(
        pal,
        "03",
        if st.schema_mode { ail_core::i18n::tr("启动命令（模板默认值）") } else { ail_core::i18n::tr("启动配置") },
        if st.schema_mode {
            ail_core::i18n::tr("模板只定义通用命令形状与默认参数：可执行文件可以留空（由「编辑参数」填写本机路径），也可填通用命令名（如 node.exe / uvx.exe）；args 里的 {key} 会被同名字段替换。")
        } else {
            ail_core::i18n::tr("启动服务时真正执行的程序与参数；只有「可执行文件」是必填。")
        },
    );
    sec_l = sec_l.child(field_shell(
        pal,
        if st.schema_mode { ail_core::i18n::tr("默认可执行文件（可留空）") } else { ail_core::i18n::tr("可执行文件") },
        "processes[0].exe",
        !st.schema_mode,
        uf::render_input(pal, &exe_ent, true, 36.0, true),
        Some(if st.schema_mode { ail_core::i18n::tr("留空表示模板不预设本地路径；可填 node.exe / uvx.exe 这类通用命令名作为默认值。") } else { ail_core::i18n::tr("填完整路径，或先在上方「快速导入」自动填入。") }),
    ));
    sec_l = sec_l.child(field_shell(pal, if st.schema_mode { ail_core::i18n::tr("默认工作目录（可留空）") } else { ail_core::i18n::tr("工作目录") }, "cwd", false, uf::render_input(pal, &cwd_ent, true, 36.0, true), Some(if st.schema_mode { ail_core::i18n::tr("通常留空，由用户在「编辑参数」里填写本机安装目录。") } else { "" })));
    sec_l = sec_l.child(grid2(
        field_shell(pal, ail_core::i18n::tr("启动参数"), "args", false, uf::render_area(pal, &args_ent, 88.0, true), Some(ail_core::i18n::tr("每行一个参数，例如 --port=8080。"))),
        field_shell(pal, ail_core::i18n::tr("环境变量"), "env", false, uf::render_area(pal, &env_ent, 88.0, true), Some(ail_core::i18n::tr("每行一条 KEY=VALUE，例如 CUDA_VISIBLE_DEVICES=0。"))),
    ));
    col = col.child(sec_l);

    // ================= 04 运行状态检测 =================
    let mut sec_st = section_card(pal, "04", ail_core::i18n::tr("运行状态检测"), ail_core::i18n::tr("决定启动器如何判断服务是否在运行；默认手动判断。"));
    sec_st = sec_st.child(field_shell(
        pal,
        ail_core::i18n::tr("检测方式"),
        "status.kind",
        false,
        pills_row(pal, owner, "ns-status-type", &st.status_type, &[("none", ail_core::i18n::tr("不检测（手动）")), ("port", ail_core::i18n::tr("端口检测")), ("process", ail_core::i18n::tr("进程检测"))], "status_type"),
        Some(ail_core::i18n::tr("端口检测会检查本机是否监听指定端口；进程检测按进程名判断。")),
    ));
    let sp_ent = uf::input_ent(root, &ik("statusPort"), window, cx, "", ail_core::i18n::tr("如 11434"), false);
    let sm_ent = uf::input_ent(root, &ik("statusMatch"), window, cx, "", ail_core::i18n::tr("命令行匹配子串（可选）"), false);
    let spc_ent = uf::input_ent(root, &ik("statusProc"), window, cx, "", ail_core::i18n::tr("进程名（不带 .exe 也可）"), false);
    match st.status_type.as_str() {
        "port" => sec_st = sec_st.child(grid2(
            field_shell(pal, ail_core::i18n::tr("监听端口"), "status.port", true, uf::render_input(pal, &sp_ent, true, 36.0, true), Some(ail_core::i18n::tr("1–65535，例如 11434。"))),
            field_shell(pal, ail_core::i18n::tr("命令行匹配"), "status.cmdMatch", false, uf::render_input(pal, &sm_ent, true, 36.0, true), Some(ail_core::i18n::tr("可选；用于避免同端口其它程序误判。"))),
        )),
        "process" => sec_st = sec_st.child(field_shell(pal, ail_core::i18n::tr("进程名"), "status.processName", true, uf::render_input(pal, &spc_ent, true, 36.0, true), Some(ail_core::i18n::tr("例如 cloudflared，不带 .exe 也可以。")))),
        _ => {}
    }
    col = col.child(sec_st);

    // ================= 05 版本与自动更新 =================
    let mut sec_u = section_card(pal, "05", ail_core::i18n::tr("版本与自动更新"), ail_core::i18n::tr("选择不自动更新时可完全留空；选择 GitHub / PyPI / npm 后按需补全仓库、包名与当前版本检测。"));
    sec_u = sec_u.child(field_shell(
        pal,
        ail_core::i18n::tr("更新来源"),
        "update.kind",
        false,
        pills_row(pal, owner, "ns-uk", &st.update_kind, &[
            ("none", ail_core::i18n::tr("不自动更新")), ("github-release", "GitHub Release"), ("github-tags", "GitHub Tags"),
            ("github-commits", "GitHub Commits"), ("pypi", "PyPI"), ("npm", "npm"),
        ], "update_kind"),
        Some(ail_core::i18n::tr("只影响「检查更新 / 一键更新」；不会在保存时自动下载。")),
    ));

    if st.update_kind != "pypi" && st.update_kind != "npm" {
        let repo_ent = uf::input_ent(root, &ik("repoUrl"), window, cx, "", ail_core::i18n::tr("owner/repo 或 https://github.com/owner/repo"), false);
        let repo_row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, &repo_ent, true, 36.0, true)))
            .child(widgets::btn_id(pal, "ns-gh-lookup", BtnKind::Tonal, Some("cloud"), if st.lookup_busy { ail_core::i18n::tr("查询中…") } else { ail_core::i18n::tr("在线补全") }, true, !st.lookup_busy, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.start_ns_lookup(rcx)).ok(); }
            }));
        let repo_req = st.update_kind != "none";
        sec_u = sec_u.child(field_shell(pal, ail_core::i18n::tr("Git 仓库地址"), "update.repo", repo_req, repo_row.into_any_element(), Some(ail_core::i18n::tr("点「在线补全」查询 GitHub 仓库，自动填入图标、下载匹配与版本来源。"))));

        if let Some(onl) = &st.online {
            sec_u = sec_u.child(render_online_card(pal, owner, onl));
            if !onl.search_candidates.is_empty() {
                let mut cands = div().mt(px(8.0)).mb(px(12.0)).flex().flex_wrap().items_center().gap(px(6.0)).child(div().text_size(px(12.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("候选仓库：")));
                for (i, cand) in onl.search_candidates.iter().take(8).enumerate() {
                    let cr = cand.clone();
                    cands = cands.child(widgets::btn_id(pal, format!("ns-repo-cand-{i}"), BtnKind::Outlined, None, cr.clone(), true, true, {
                        let ow = owner.clone();
                        move |_ev, w, cx| {
                            ow.update(cx, |r, rcx| {
                                uf::set_input(r, &ik("repoUrl"), &cr, w, rcx);
                                r.start_ns_lookup(rcx);
                            }).ok();
                        }
                    }));
                }
                sec_u = sec_u.child(cands);
            }
        }

        sec_u = sec_u.child(field_shell(
            pal,
            ail_core::i18n::tr("本机当前版本检测方式"),
            "update.currentType",
            false,
            pills_row(pal, owner, "ns-ct", &st.current_type, &[("exe", ail_core::i18n::tr("exe 文件信息")), ("cmd", ail_core::i18n::tr("命令行输出")), ("file", ail_core::i18n::tr("文本文件")), ("json", ail_core::i18n::tr("JSON 文件")), ("npm", ail_core::i18n::tr("npm 全局包")), ("uvcache", ail_core::i18n::tr("uv 缓存"))], "current_type"),
            Some(ail_core::i18n::tr("决定「当前版本」如何读取；一般保持 exe 文件信息即可。")),
        ));
        if !st.schema_mode {
            let cp_ent = uf::input_ent(root, &ik("currentPath"), window, cx, "", ail_core::i18n::tr("留空则用上面的可执行文件路径"), false);
            sec_u = sec_u.child(field_shell(pal, ail_core::i18n::tr("检测目标路径（本机）"), "update.currentPath", false, uf::render_input(pal, &cp_ent, true, 36.0, true), Some(ail_core::i18n::tr("本机实例属性；留空沿用「编辑参数」里的可执行文件。"))));
        }
        if st.current_type == "cmd" {
            let ca_ent = uf::area_ent(root, &ik("currentArgsText"), window, cx, "", ail_core::i18n::tr("每行一个参数，如 --version"));
            let cr_ent = uf::input_ent(root, &ik("currentRegex"), window, cx, "", ail_core::i18n::tr(r"提取版本的正则，如 ([0-9]+\.[0-9]+\.[0-9]+)"), false);
            sec_u = sec_u.child(grid2(
                field_shell(pal, ail_core::i18n::tr("版本命令参数"), "update.currentArgs", false, uf::render_area(pal, &ca_ent, 66.0, true), Some(ail_core::i18n::tr("每行一个参数。"))),
                field_shell(pal, ail_core::i18n::tr("版本提取正则"), "update.currentRegex", false, uf::render_input(pal, &cr_ent, true, 36.0, true), None),
            ));
        } else if st.current_type == "file" {
            let cr_ent = uf::input_ent(root, &ik("currentRegex"), window, cx, "", ail_core::i18n::tr(r#"提取版本的正则，如 __version__\s*=\s*["']([^"']+)["']"#), false);
            sec_u = sec_u.child(field_shell(pal, ail_core::i18n::tr("版本提取正则"), "update.currentRegex", false, uf::render_input(pal, &cr_ent, true, 36.0, true), Some(ail_core::i18n::tr("从文本文件内容中提取版本号；建议只保留一个捕获组。"))));
        }
        if st.update_kind == "github-release" {
            let ar_ent = uf::input_ent(root, &ik("assetRegex"), window, cx, "", ail_core::i18n::tr(r"匹配安装包文件名，如 windows.*amd64\.zip$"), false);
            let tp_ent = uf::input_ent(root, &ik("toPath"), window, cx, "", ail_core::i18n::tr("zip 内要替换的目标文件相对路径，如 myapp.exe"), false);
            let td_ent = uf::input_ent(root, &ik("toDir"), window, cx, "", ail_core::i18n::tr(r"安装目标目录，如 E:\tools\myapp"), false);
            sec_u = sec_u.child(field_shell(pal, ail_core::i18n::tr("资产匹配正则"), "update.assetRegex", false, uf::render_input(pal, &ar_ent, true, 36.0, true), Some(ail_core::i18n::tr("用于从 Release 附件里挑出当前平台的安装包。"))));
            if !st.schema_mode {
                sec_u = sec_u.child(grid2(
                    field_shell(pal, ail_core::i18n::tr("解压内路径（本机）"), "update.toPath", false, uf::render_input(pal, &tp_ent, true, 36.0, true), Some(ail_core::i18n::tr("本机实例属性，例如 myapp.exe 或目录名。"))),
                    field_shell(pal, ail_core::i18n::tr("安装目录（本机）"), "update.toDir", false, uf::render_input(pal, &td_ent, true, 36.0, true), Some(ail_core::i18n::tr("本机实例属性，例如 E:\\tools\\myapp。"))),
                ));
            }
            let zip_on = st.zip_strip_root;
            sec_u = sec_u.child(field_shell(
                pal,
                ail_core::i18n::tr("压缩包顶层目录"),
                "update.zipStripRoot",
                false,
                widgets::btn_id(pal, "ns-zip-strip", if zip_on { BtnKind::Tonal } else { BtnKind::Outlined }, Some("check"), if zip_on { ail_core::i18n::tr("已开启：解压去掉顶层目录") } else { ail_core::i18n::tr("解压去掉顶层目录") }, true, true, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| { ow.update(cx, |r, rcx| { if let Some(Modal::Svc(s)) = r.modal.as_mut() { s.zip_strip_root = !s.zip_strip_root; } rcx.notify(); }).ok(); }
                }).into_any_element(),
                Some(ail_core::i18n::tr("很多 GitHub 压缩包会多包一层版本目录，开启后会先剥掉这层再解压。")),
            ));
        }
    } else {
        let is_npm = st.update_kind == "npm";
        let pkg_ent = uf::input_ent(root, &ik("pypiPackage"), window, cx, "", if is_npm { ail_core::i18n::tr("如 @deepseek-ai/dsh") } else { ail_core::i18n::tr("如 open-webui") }, false);
        sec_u = sec_u.child(field_shell(
            pal,
            if is_npm { ail_core::i18n::tr("npm 包名") } else { ail_core::i18n::tr("PyPI 包名") },
            "update.package",
            true,
            uf::render_input(pal, &pkg_ent, true, 36.0, true),
            Some(if is_npm { ail_core::i18n::tr("例如 @deepseek-ai/dsh。") } else { ail_core::i18n::tr("例如 open-webui。") }),
        ));
    }
    if !st.schema_mode {
        let cv_ent = uf::input_ent(root, &ik("currentVersion"), window, cx, "", ail_core::i18n::tr("手动钉死当前版本（留空 = 自动检测）"), false);
        let un_ent = uf::input_ent(root, &ik("updateNote"), window, cx, "", ail_core::i18n::tr("版本更新备注说明（可选）"), false);
        sec_u = sec_u.child(grid2(
            field_shell(pal, ail_core::i18n::tr("手动版本（本机）"), "update.currentVersion", false, uf::render_input(pal, &cv_ent, true, 36.0, true), Some(ail_core::i18n::tr("一般留空，避免把自动检测值钉死。"))),
            field_shell(pal, ail_core::i18n::tr("更新备注（本机）"), "update.note", false, uf::render_input(pal, &un_ent, false, 36.0, true), Some(ail_core::i18n::tr("只属于当前服务实例，不会写进模板。"))),
        ));
    }
    col = col.child(sec_u);

    // ================= 06 参数字段 =================
    let mut sec_f = section_card(pal, "06", &ail_core::tf!("参数字段定义（{} 项，可选）", st.field_rows.len()), ail_core::i18n::tr("这些字段会出现在引用此模板的所有服务的「编辑参数」里；默认值可留空（没有默认值，由用户填写）。不配置也能正常启动服务。"));
    sec_f = sec_f.child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .mb(px(10.0))
            .child(div().text_size(px(12.0)).line_height(px(18.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("支持 bool / text / number / select / path 等类型；参数键名会自动生成，可手动修改。")))
            .child(widgets::btn_id(pal, "ns-add-field", BtnKind::Tonal, Some("plus"), ail_core::i18n::tr("新增参数"), true, true, {
                let ow = owner.clone();
                move |_ev, w, cx| {
                    ow.update(cx, |r, rcx| {
                        let mut added: Option<(u64, FieldSpec)> = None;
                        if let Some(Modal::Svc(s)) = r.modal.as_mut() {
                            let fid = s.next_fid;
                            s.next_fid += 1;
                            let idx = s.field_rows.len() + 1;
                            let f = FieldSpec {
                                key: format!("arg{idx}"), label: ail_core::tf!("参数 {idx}"), arg: Some(format!("--arg{idx}")),
                                env: None, group: "advanced".into(), kind: "text".into(), default: None,
                                desc: None, unit: None, options: None, flag_only: false, invert: false, sep: None, multi: false, arg_false: None, repeat_arg: false,
                            };
                            s.field_rows.push((fid, f.clone()));
                            added = Some((fid, f));
                        }
                        if let Some((fid, f)) = added {
                            write_field_row(r, fid, &f, w, rcx);
                        }
                        rcx.notify();
                    }).ok();
                }
            })),
    );
    if st.field_rows.is_empty() {
        sec_f = sec_f.child(
            div()
                .w_full()
                .py(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("还没有参数项；点右上角「新增参数」添加第一项。")),
        );
    }
    for (idx, (fid, _f)) in st.field_rows.iter().enumerate() {
        sec_f = sec_f.child(render_field_row(root, pal, owner, window, cx, *fid, idx));
    }
    col = col.child(sec_f);

    // ================= 07 说明与 AI 补充 =================
    let notes_ent = uf::area_ent(root, &ik("notes"), window, cx, "", ail_core::i18n::tr("服务说明、注意事项或常用命令（会显示在服务详情页）"));
    let ai_notes_ent = uf::input_ent(root, &ik("aiNotes"), window, cx, "", ail_core::i18n::tr("给 AI 的补充要求，如：用 5080 显卡跑、端口固定 5000"), false);
    let mut sec_n = section_card(pal, "07", ail_core::i18n::tr("说明与 AI 补充"), ail_core::i18n::tr("备注会显示在服务详情页；AI 补充输入只影响本次 AI 请求，不会写进配置。"));
    sec_n = sec_n.child(field_shell(pal, if st.schema_mode { ail_core::i18n::tr("模板说明") } else { ail_core::i18n::tr("服务说明") }, "notes", false, uf::render_area(pal, &notes_ent, 76.0, false), Some(ail_core::i18n::tr("可留空；显示在服务详情页底部的说明卡片。"))));
    sec_n = sec_n.child(field_shell(pal, ail_core::i18n::tr("AI 补充说明"), ail_core::i18n::tr("仅用于 AI 请求"), false, uf::render_input(pal, &ai_notes_ent, false, 36.0, true), Some(ail_core::i18n::tr("点击「AI 生成 / 完善」时一并发送给 AI，不会写进模板或服务定义。"))));
    col = col.child(sec_n);

    col.into_any_element()
}

/// 表单里统一规格的字段块：标签 12.5px 半粗 + 必填胶囊 + 右侧淡色配置键；控件 36px；说明 11.5px。
fn field_shell(
    pal: &Palette,
    label: &str,
    key: &str,
    required: bool,
    control: AnyElement,
    desc: Option<&str>,
) -> AnyElement {
    let mut left = div().flex().items_center().gap(px(6.0)).min_w(px(0.0));
    left = left.child(
        div()
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.on_surface)
            .whitespace_nowrap()
            .child(label.to_string()),
    );
    if required {
        left = left.child(
            div()
                .flex_none()
                .px(px(6.0))
                .py(px(1.5))
                .radius(4.0)
                .bg(tokens::mix(pal.err, pal.surface_1, 14.0))
                .text_color(pal.err)
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(ail_core::i18n::tr("必填")),
        );
    }
    let mut head = div().w_full().flex().items_center().justify_between().gap(px(10.0)).child(left);
    if !key.is_empty() {
        head = head.child(
            div()
                .flex_none()
                .font_family(tokens::MONO)
                .text_size(px(10.0))
                .text_color(pal.on_surface_dim)
                .whitespace_nowrap()
                .child(key.to_string()),
        );
    }
    let mut b = div()
        .w_full()
        .min_w(px(0.0))
        .mb(px(14.0))
        .child(head)
        .child(div().mt(px(6.0)).w_full().child(control));
    if let Some(d) = desc.filter(|s| !s.trim().is_empty()) {
        b = b.child(
            div()
                .mt(px(4.0))
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(pal.on_surface_dim)
                .child(d.to_string()),
        );
    }
    b.into_any_element()
}

fn render_field_row(root: &mut Root, pal: &Palette, owner: &WeakEntity<Root>, window: &mut Window, cx: &mut Context<Root>, fid: u64, idx: usize) -> AnyElement {
    let base = root.modal.as_ref().and_then(|m| match m {
        Modal::Svc(s) => s.field_rows.iter().find(|(id, _)| *id == fid).map(|(_, f)| f.clone()),
        _ => None,
    }).unwrap_or_default();

    let mut mk_in = |r: &mut Root, suffix: &str, init: &str| -> arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState> {
        let k = fkey(fid, suffix);
        if r.inputs.contains_key(&k) {
            uf::input_ent(r, &k, window, cx, "", "", false)
        } else {
            uf::input_ent(r, &k, window, cx, init, "", false)
        }
    };
    let key_e = mk_in(root, "key", &base.key);
    let label_e = mk_in(root, "label", &base.label);
    let kind_e = mk_in(root, "kind", &base.kind);
    let group_e = mk_in(root, "group", &base.group);
    let mode_e = mk_in(root, "mode", if base.env.as_deref().map(|s| !s.is_empty()).unwrap_or(false) { "env" } else { "arg" });
    let arg_e = mk_in(root, "arg", base.arg.as_deref().unwrap_or(""));
    let env_e = mk_in(root, "env", base.env.as_deref().unwrap_or(""));
    let def_e = mk_in(root, "default", base.default.as_deref().unwrap_or(""));
    let unit_e = mk_in(root, "unit", base.unit.as_deref().unwrap_or(""));
    let desc_e = mk_in(root, "desc", base.desc.as_deref().unwrap_or(""));

    let kind_cur = kind_e.read(cx).value().to_string();
    let group_cur = group_e.read(cx).value().to_string();
    let mode_cur = mode_e.read(cx).value().to_string();

    // 小胶囊组：直接 set_value 写回对应 InputState。
    let mini_group = |id_p: &str, opts: &[(&str, &str)], cur: &str, target: &arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState>| -> AnyElement {
        let mut row = div().flex().flex_row().items_center().gap(px(4.0));
        for (i, (v, l)) in opts.iter().enumerate() {
            let active = cur == *v;
            let tv = target.clone();
            let vs = v.to_string();
            let ls = (*l).to_string();
            let idp_s = id_p.to_string();
            let ow = owner.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("{idp_s}-{i}")))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .px(px(11.0))
                    .radius(tokens::R_FULL)
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .whitespace_nowrap()
                    .bg(if active { pal.p_c } else { pal.surface })
                    .text_color(if active { pal.on_p_c } else { pal.on_surface_var })
                    .border_1()
                    .border_color(if active { tokens::transparent() } else { pal.outline_var })
                    .on_click(move |_ev, w, cx| {
                        let v2 = vs.clone();
                        tv.update(cx, |s, scx| s.set_value(v2, w, scx));
                        ow.update(cx, |_r, rcx| rcx.notify()).ok();
                    })
                    .child(ls),
            );
        }
        row.into_any_element()
    };

    let kind_pills = mini_group(
        &format!("fk-kind-{fid}"),
        &[("text", ail_core::i18n::tr("文本")), ("number", ail_core::i18n::tr("数值")), ("bool", ail_core::i18n::tr("开关")), ("select", ail_core::i18n::tr("选项")), ("path", ail_core::i18n::tr("路径")), ("password", ail_core::i18n::tr("密码"))],
        &kind_cur,
        &kind_e,
    );
    let group_pills = mini_group(&format!("fk-group-{fid}"), &[("basic", ail_core::i18n::tr("常用")), ("advanced", ail_core::i18n::tr("高级"))], &group_cur, &group_e);
    let mode_pills = mini_group(&format!("fk-mode-{fid}"), &[("arg", ail_core::i18n::tr("命令行参数")), ("env", ail_core::i18n::tr("环境变量"))], &mode_cur, &mode_e);

    // 统一的字段小标题：淡色 11px，位于控件上方。
    let cap = |t: &str| {
        div()
            .mb(px(5.0))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.on_surface_dim)
            .whitespace_nowrap()
            .child(t.to_string())
    };

    let badge = div()
        .mb(px(5.0))
        .h(px(32.0))
        .flex()
        .items_center()
        .px(px(9.0))
        .radius(tokens::R_FULL)
        .bg(tokens::mix(pal.p, pal.surface, 14.0))
        .text_color(pal.p)
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .font_family(tokens::MONO)
        .child(format!("#{idx}"));

    let top_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(10.0))
        .child(badge)
        .child(
            div()
                .w(px(220.0))
                .flex_none()
                .child(cap(ail_core::i18n::tr("配置键")))
                .child(uf::render_input(pal, &key_e, true, 32.0, true)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(cap(ail_core::i18n::tr("显示名称")))
                .child(uf::render_input(pal, &label_e, false, 32.0, true)),
        )
        .child(widgets::btn_id(pal, format!("frow-del-{fid}"), BtnKind::Danger, Some("trash"), ail_core::i18n::tr("删除"), true, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, rcx| {
                    if let Some(Modal::Svc(s)) = r.modal.as_mut() {
                        s.field_rows.retain(|(id, _)| *id != fid);
                    }
                    r.inputs.retain(|k, _| !k.starts_with(&format!("ns:f:{fid}:")));
                    rcx.notify();
                }).ok();
            }
        }));

    let option_row = div()
        .w_full()
        .mt(px(12.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_end()
        .gap(px(20.0))
        .child(div().flex_none().child(cap(ail_core::i18n::tr("显示分组"))).child(group_pills))
        .child(div().flex_none().child(cap(ail_core::i18n::tr("传参方式"))).child(mode_pills))
        .child(div().flex_none().child(cap(ail_core::i18n::tr("字段类型"))).child(kind_pills));

    let active_map = if mode_cur == "env" { &env_e } else { &arg_e };
    let map_caption = if mode_cur == "env" { ail_core::i18n::tr("环境变量名") } else { ail_core::i18n::tr("命令行参数名") };
    let map_row = div()
        .w_full()
        .mt(px(12.0))
        .flex()
        .flex_row()
        .items_end()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(cap(map_caption))
                .child(uf::render_input(pal, active_map, true, 32.0, true)),
        )
        .child(
            div()
                .w(px(200.0))
                .flex_none()
                .child(cap(ail_core::i18n::tr("默认值（可选）")))
                .child(uf::render_input(pal, &def_e, false, 32.0, true)),
        )
        .child(
            div()
                .w(px(96.0))
                .flex_none()
                .child(cap(ail_core::i18n::tr("单位（可选）")))
                .child(uf::render_input(pal, &unit_e, false, 32.0, true)),
        );

    let desc_row = div()
        .w_full()
        .mt(px(12.0))
        .child(cap(ail_core::i18n::tr("字段说明（可选）")))
        .child(uf::render_input(pal, &desc_e, false, 32.0, true));

    div()
        .w_full()
        .mb(px(10.0))
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface)
        .border_1()
        .border_color(pal.outline_var)
        .child(top_row)
        .child(option_row)
        .child(map_row)
        .child(desc_row)
        .into_any_element()
}

fn render_online_card(pal: &Palette, owner: &WeakEntity<Root>, onl: &lookup::OnlineLookupResult) -> AnyElement {
    if !onl.ok {
        return div().mt(px(8.0)).child(uf::alert(pal, "err", ail_core::i18n::tr("在线查询未成功"), onl.error.as_deref().unwrap_or(ail_core::i18n::tr("未找到匹配的 GitHub 仓库，可手动填写 owner/repo")))).into_any_element();
    }
    let mut meta = div().mt(px(8.0)).flex().flex_wrap().gap(px(6.0));
    if let Some(r) = &onl.repo {
        meta = meta.child(uf::badge(pal, &ail_core::tf!("仓库 {r}"), true, pal.p));
    }
    if onl.stars > 0 {
        meta = meta.child(uf::badge(pal, &format!("★ {} stars · {} forks", onl.stars, onl.forks), false, pal.on_surface_var));
    }
    if let Some(lt) = &onl.latest_tag {
        meta = meta.child(uf::badge(pal, &ail_core::tf!("最新版本 {lt}"), false, pal.ok));
    }
    if let Some(ls) = &onl.logo_source {
        meta = meta.child(uf::badge(pal, &ail_core::tf!("logo 来源：{ls}"), false, pal.on_surface_dim));
    }
    let meta_txt = ail_core::tf!("README {} 字 · 文档 {} 篇", onl.readme_chars, onl.doc_files);
    meta = meta.child(uf::badge(pal, &meta_txt, false, pal.on_surface_dim));

    let mut assets_row = div().mt(px(8.0)).flex().flex_wrap().gap(px(6.0));
    for (i, a) in onl.assets.iter().take(8).enumerate() {
        let url = a.url.clone();
        let name = if a.size > 0 { format!("{}（{} MB）", a.name, a.size / 1024 / 1024) } else { a.name.clone() };
        let ow = owner.clone();
        assets_row = assets_row.child(
            div()
                .id(SharedString::from(format!("ns-asset-{i}")))
                .px(px(8.0))
                .py(px(4.0))
                .radius(tokens::R_S)
                .cursor_pointer()
                .bg(pal.surface)
                .border_1()
                .border_color(pal.outline_var)
                .text_size(px(10.5))
                .text_color(pal.p)
                .on_click(move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.open_web(&url, rcx)).ok(); })
                .child(name),
        );
    }

    div()
        .mt(px(10.0))
        .w_full()
        .p(px(12.0))
        .radius(tokens::R_M)
        .bg(pal.surface)
        .border_1()
        .border_color(pal.outline_var)
        .child(meta)
        .when(!onl.assets.is_empty(), |e| e.child(div().mt(px(8.0)).text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("最新 Release 下载资产（点击浏览器打开）："))).child(assets_row))
        .when(!onl.release_tags.is_empty(), |e| {
            let tags = onl.release_tags.iter().take(8).cloned().collect::<Vec<_>>().join("、");
            e.child(div().mt(px(8.0)).text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::tf!("最近 tags：{tags}")))
        })
        .into_any_element()
}

fn pills_row(pal: &Palette, owner: &WeakEntity<Root>, prefix: &str, cur: &str, opts: &[(&str, &str)], field: &str) -> AnyElement {
    let mut row = div().flex().flex_wrap().gap(px(5.0));
    let field_s = field.to_string();
    for (i, (v, label)) in opts.iter().enumerate() {
        let active = cur == *v;
        let vs = v.to_string();
        let ow = owner.clone();
        let fld = field_s.clone();
        row = row.child(widgets::btn_id(
            pal,
            format!("{prefix}-{i}"),
            if active { BtnKind::Tonal } else { BtnKind::Outlined },
            None,
            *label,
            true,
            true,
            move |_ev, _w, cx| {
                let v_c = vs.clone();
                let f_c = fld.clone();
                ow.update(cx, |r, rcx| {
                    if let Some(Modal::Svc(s)) = r.modal.as_mut() {
                        match f_c.as_str() {
                            "status_type" => s.status_type = v_c,
                            "update_kind" => s.update_kind = v_c,
                            "current_type" => s.current_type = v_c,
                            _ => {}
                        }
                    }
                    rcx.notify();
                }).ok();
            },
        ));
    }
    row.into_any_element()
}

fn section_card(pal: &Palette, idx: &str, title: &str, sub: &str) -> arc_gpui::gpui_kit::Div {
    let head = div()
        .w_full()
        .mb(px(14.0))
        .flex()
        .items_start()
        .gap(px(10.0))
        .child(
            div()
                .w(px(26.0))
                .h(px(22.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .radius(7.0)
                .bg(tokens::mix(pal.p, pal.surface_1, 14.0))
                .text_color(pal.p)
                .font_family(tokens::MONO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(10.5))
                .child(idx.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(20.0))
                        .text_color(pal.on_surface)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(pal.on_surface_dim)
                        .child(sub.to_string()),
                ),
        );
    div()
        .w_full()
        .flex_none()
        .mb(px(14.0))
        .p(px(18.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(head)
}

fn grid2(a: AnyElement, b: AnyElement) -> AnyElement {
    div().w_full().flex_none().flex().flex_row().gap(px(14.0)).child(div().flex_1().min_w(px(0.0)).child(a)).child(div().flex_1().min_w(px(0.0)).child(b)).into_any_element()
}

