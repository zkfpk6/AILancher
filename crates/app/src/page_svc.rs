//! 服务详情页：头部操作 + 命令行条 + 日志控制台（对应 `renderMain(svc)` 一段）。

use ail_core::models::ServiceDef;
use ail_core::runner::{ServiceStatus, SvcState};
use arc_gpui::gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::icons;
use crate::pages::{self, View};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::ToastLevel;
use crate::widgets::{self, BtnKind};

pub fn state_text_key(st: SvcState) -> &'static str {
    match st {
        SvcState::Running => "running",
        SvcState::Starting => "starting",
        SvcState::Stopping => "stopping",
        SvcState::Error => "error",
        SvcState::Stopped => "stopped",
    }
}

pub fn state_text(st: SvcState) -> &'static str {
    match st {
        SvcState::Running => ail_core::i18n::tr("运行中"),
        SvcState::Starting => ail_core::i18n::tr("启动中"),
        SvcState::Stopping => ail_core::i18n::tr("停止中"),
        SvcState::Error => ail_core::i18n::tr("异常"),
        SvcState::Stopped => ail_core::i18n::tr("已停止"),
    }
}

/// 命令行的展示文本：每个进程一行。
pub fn cmd_lines(def: &ServiceDef) -> Vec<String> {
    fn quote(s: &str) -> String {
        if s.is_empty() || s.contains(' ') || s.contains('\t') {
            format!("\"{s}\"")
        } else {
            s.to_string()
        }
    }
    // 把 `{字段key}` 占位符替换成字段默认值（现役由后端下发解析后的命令）
    fn subst(arg: &str, def: &ServiceDef) -> String {
        let mut s = arg.to_string();
        for f in &def.fields {
            if let Some(v) = f.default.as_ref() {
                s = s.replace(&format!("{{{}}}", f.key), v);
            }
        }
        s
    }
    let mut out = Vec::new();
    for p in &def.processes {
        if p.exe.is_empty() && p.args.is_empty() {
            continue;
        }
        let mut parts = vec![quote(&subst(&p.exe, def))];
        for a in &p.args {
            parts.push(quote(&subst(a, def)));
        }
        out.push(parts.join(" "));
    }
    out
}

/// `currentConfigName`：当前 `--config` 指向的配置文件标签。
pub fn current_config_name(def: &ServiceDef) -> String {
    let files = match def.config_files.as_ref() {
        Some(f) if !f.is_empty() => f,
        _ => return String::new(),
    };
    let cur = def
        .fields
        .iter()
        .find(|f| f.key == "config")
        .and_then(|f| f.default.clone())
        .unwrap_or_default()
        .to_lowercase();
    let hit = if !cur.is_empty() {
        files.iter().find(|c| c.path.replace('\\', "/").to_lowercase() == cur.replace('\\', "/"))
    } else {
        Some(&files[0])
    };
    match hit {
        Some(c) => c.label.clone(),
        None => files.first().map(|c| c.label.clone()).unwrap_or_default(),
    }
}

/// 终端颜色控制码清理（`stripAnsi`）。
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            match it.peek() {
                Some(']') => {
                    // OSC：吃到 BEL 或 ESC \
                    it.next();
                    while let Some(n) = it.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' {
                            if it.peek() == Some(&'\\') {
                                it.next();
                            }
                            break;
                        }
                    }
                }
                Some('[') => {
                    it.next();
                    // CSI：参数字节 0-9 ; ? ，中间字节 0x20-0x2F，终止字节 0x40-0x7E
                    while let Some(&n) = it.peek() {
                        let code = n as u32;
                        if (0x40..=0x7e).contains(&code) {
                            it.next();
                            break;
                        }
                        if (0x20..=0x3f).contains(&code) {
                            it.next();
                        } else {
                            break;
                        }
                    }
                }
                Some(_) => {
                    it.next();
                }
                None => {}
            }
            continue;
        }
        let code = c as u32;
        if code < 0x20 && c != '\t' && c != '\n' && c != '\r' {
            continue;
        }
        out.push(c);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Normal,
    Sys,
    Err,
}

pub fn line_kind(text: &str) -> LineKind {
    for p in [ail_core::i18n::tr("[启动"), ail_core::i18n::tr("[停止"), ail_core::i18n::tr("[进程退出"), ail_core::i18n::tr("[提权启动"), "[env]"] {
        if text.starts_with(p) {
            return LineKind::Sys;
        }
    }
    let lower = text.to_lowercase();
    for k in ["error", "fail", "exception", ail_core::i18n::tr("错误"), ail_core::i18n::tr("失败"), "denied", "refused"] {
        if lower.contains(k) {
            return LineKind::Err;
        }
    }
    LineKind::Normal
}

fn state_chip(pal: &Palette, st: SvcState) -> impl IntoElement {
    let col = pages::state_color(pal, st);
    let (fg, bg, bc) = match st {
        SvcState::Running | SvcState::Starting | SvcState::Error => (
            col,
            tokens::mix(col, tokens::transparent(), 10.0),
            tokens::mix(col, tokens::transparent(), 40.0),
        ),
        _ => (pal.on_surface_var, tokens::transparent(), pal.outline_var),
    };
    div()
        .h(px(30.0))
        .pl(px(11.0))
        .pr(px(13.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.0))
        .radius(8.0)
        .border_1()
        .border_color(bc)
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(pages::dot(pal, st, 6.0))
        .child(state_text(st))
}

pub fn render(v: &View) -> AnyElement {
    let pal = *v.pal;
    let cur = v.selected.unwrap_or("");
    let def = match v.defs.iter().find(|d| d.id.eq_ignore_ascii_case(cur)) {
        Some(d) => d,
        None => return pages::empty_state(&pal).into_any_element(),
    };
    let status: Option<&ServiceStatus> = v.status_of(&def.id);
    let st = status.map(|s| s.state).unwrap_or(SvcState::Stopped);
    let accent = v.accent(def);
    let entity = v.entity.clone();
    let id = def.id.clone();
    let running = matches!(st, SvcState::Running | SvcState::Starting);
    let name = if def.name.is_empty() { def.id.clone() } else { def.name.clone() };

    // 模板缺失态（首次启动同步尚未完成 / 模板文件暂时不可用）：
    // 明确展示「模板加载中」，而不是空白参数与没有更新提示；同步完成 reload_services 后自动恢复。
    if def.schema.is_some() && def.schema_missing {
        let sid_label = def.schema.clone().unwrap_or_default();
        let sync_btn = {
            let ent = entity.clone();
            widgets::btn_id(
                &pal,
                "svc-schema-missing-sync",
                BtnKind::Filled,
                Some("refresh"),
                ail_core::i18n::tr("立即同步模板"),
                true,
                true,
                move |_ev, _w, cx| {
                    ent.update(cx, |r, rcx| {
                        r.start_template_sync(false, false, rcx);
                        r.toast(ail_core::i18n::tr("正在同步模板，完成后会自动恢复配置参数与更新信息"), ToastLevel::Info, rcx);
                    }).ok();
                },
            )
        };
        return div()
            .id("main-scroll")
            .overflow_y_scroll()
            .size_full()
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(24.0))
            .flex()
            .flex_col()
            .child(pages::page_head(&pal, &name, ail_core::i18n::tr("服务模板尚未加载完成").to_string(), vec![]))
            .child(
                div()
                    .w_full()
                    .p(px(18.0))
                    .radius(tokens::R_M)
                    .bg(pal.surface_1)
                    .border_1()
                    .border_color(pal.outline_var)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(uf::alert(
                        &pal,
                        "warn",
                        ail_core::i18n::tr("模板正在加载 / 同步中"),
                        &ail_core::tf!("这个服务引用的模板「{}」当前还没有加载到本地，所以暂时无法显示配置参数与更新信息。请稍候，启动时的静默模板同步完成后会自动恢复；也可以点击下方按钮立即同步。", sid_label),
                    ))
                    .child(div().flex().items_center().gap(px(8.0)).child(sync_btn)),
            )
            .into_any_element();
    }

    // ---- 头部
    let cfg_name = current_config_name(def);
    let mut title = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(0.0))
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(26.0))
                .text_color(pal.on_surface)
                .whitespace_nowrap()
                .child(name.clone()),
        );
    if !cfg_name.is_empty() {
        title = title.child(
            div()
                .ml(px(10.0))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(3.0))
                .radius(999.0)
                .bg(tokens::mix(accent, tokens::transparent(), 14.0))
                .text_color(accent)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .child(icons::icon("doc", 12.0, accent))
                .child(cfg_name),
        );
    }
    // 版本胶囊：始终保留当前版本；有更新时展示「当前版本 → 最新版本」。
    let u_st = v.update_states.get(&def.id.to_lowercase());
    let brief_v = |raw: &str| -> String {
        let t = raw.trim();
        if t.is_empty() { String::new() } else if t.starts_with('v') || t.starts_with('V') { t.to_string() } else { format!("v{t}") }
    };
    let cur_v = u_st
        .and_then(|u| u.current.clone().filter(|s| !s.trim().is_empty()))
        .or_else(|| u_st.and_then(|u| u.latest_tag.clone().filter(|s| !s.trim().is_empty())))
        .or_else(|| u_st.and_then(|u| u.latest.clone().filter(|s| !s.trim().is_empty())));
    let latest_v = u_st
        .and_then(|u| u.latest_tag.clone().filter(|s| !s.trim().is_empty()))
        .or_else(|| u_st.and_then(|u| u.latest.clone().filter(|s| !s.trim().is_empty())));
    let has_upd = u_st.map(|u| u.available).unwrap_or(false);
    let ver_label = match (&cur_v, &latest_v) {
        (Some(c), Some(l)) if has_upd => {
            let cs = brief_v(c);
            let ls = brief_v(l);
            if cs.eq_ignore_ascii_case(&ls) { cs } else { format!("{cs} → {ls}") }
        }
        (Some(c), _) => brief_v(c),
        (None, Some(l)) => brief_v(l),
        _ => ail_core::i18n::tr("检查版本").to_string(),
    };
    let (vfg, vbg) = if has_upd {
        (tokens::c(0xE8912D), tokens::mix(tokens::c(0xE8912D), tokens::transparent(), 14.0))
    } else {
        (pal.on_surface_var, pal.surface_2)
    };
    {
        let e_ver = entity.clone();
        let id_ver = id.clone();
        title = title.child(
            div()
                .ml(px(10.0))
                .id("svc-version-capsule")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.0))
                .px(px(10.0))
                .py(px(3.0))
                .radius(999.0)
                .cursor_pointer()
                .bg(vbg)
                .border_1()
                .border_color(tokens::mix(vfg, tokens::transparent(), 65.0))
                .text_color(vfg)
                .font_family(tokens::MONO)
                .text_size(px(11.0))
                .whitespace_nowrap()
                .hover(move |s| s.bg(pal.surface_3))
                .on_click(move |_ev, _w, cx| {
                    e_ver.update(cx, |r, cx| r.open_version_modal(&id_ver, cx)).ok();
                })
                .child(icons::icon("download", 11.0, vfg))
                .child(ver_label),
        );
    }
    // 状态只是信息，不再和右侧操作按钮混排。
    title = title.child(div().ml(px(4.0)).flex_none().child(state_chip(&pal, st)));

    let svc_head = div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(18.0))
        .px(px(28.0))
        .pt(px(26.0))
        .pb(px(18.0))
        .child(crate::ui_form::svc_glyph(&pal, v.logo_paths.get(&def.id.to_lowercase()).map(|s| s.as_str()), def.icon_or_default(), 54.0, 26.0, accent))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .pt(px(3.0))
                .child(title)
                .child(
                    div()
                        .mt(px(5.0))
                        .text_size(px(13.0))
                        .text_color(pal.on_surface_var)
                        .child(def.subtitle.clone().unwrap_or_default()),
                ),
        );

    // ---- 头部操作：全部是同一规格（40px 胶囊）的按钮，按「启停 → 重启 → 调参 → 打开」排列。
    let mut actions = div().flex().flex_row().items_center().gap(px(8.0)).pt(px(4.0)).flex_none();
    {
        let e = entity.clone();
        let id2 = id.clone();
        let nm = name.clone();
        if running {
            let e_stop = entity.clone();
            let id_stop = id.clone();
            actions = actions.child(widgets::btn_id(
                &pal,
                "btn-stop",
                BtnKind::DangerFilled,
                Some("stop"),
                ail_core::i18n::tr("停止"),
                false,
                true,
                move |_, _, cx| {
                    e_stop.update(cx, |root, cx| root.stop_service(&id_stop, cx)).ok();
                },
            ));
            actions = actions.child(widgets::btn_id(
                &pal,
                "btn-restart",
                BtnKind::Outlined,
                Some("restart"),
                ail_core::i18n::tr("重启"),
                false,
                true,
                move |_, _, cx| {
                    let _ = &nm;
                    e.update(cx, |root, cx| root.restart(&id2, cx)).ok();
                },
            ));
        } else {
            actions = actions.child(widgets::btn_id(
                &pal,
                "btn-start",
                BtnKind::Filled,
                Some("bolt"),
                ail_core::i18n::tr("启动"),
                false,
                true,
                move |_, _, cx| {
                    e.update(cx, |root, cx| root.start_service(&id2, &nm, cx)).ok();
                },
            ));
        }
    }
    {
        let e = entity.clone();
        let id2 = id.clone();
        actions = actions.child(widgets::btn_id(
            &pal,
            "btn-tune",
            BtnKind::Outlined,
            Some("tune"),
            ail_core::i18n::tr("编辑参数"),
            false,
            true,
            move |_, _, cx| {
                e.update(cx, |root, cx| root.open_drawer(&id2, cx)).ok();
            },
        ));
    }
    if let Some(web) = def.web.as_ref().filter(|w| !w.is_empty()) {
        let e = entity.clone();
        let w = web.clone();
        actions = actions.child(widgets::btn_id(
            &pal,
            "btn-open",
            BtnKind::Outlined,
            Some("external"),
            ail_core::i18n::tr("打开"),
            false,
            true,
            move |_, _, cx| {
                e.update(cx, |root, cx| root.open_web(&w, cx)).ok();
            },
        ));
    }
    let svc_head = svc_head.child(actions);

    // ---- 命令行条（含 override 参数与环境变量展开）
    let ov = crate::drawer::find_ov(v.overrides, &def.id);
    let mut lines: Vec<String> = Vec::new();
    for (i, p) in def.processes.iter().enumerate() {
        if p.exe.is_empty() && p.args.is_empty() { continue; }
        let s = if i == 0 { ail_core::command::build(def, ov).display() } else { ail_core::command::build_secondary(def, i, ov).display() };
        if !s.trim().is_empty() { lines.push(s); }
    }
    if lines.is_empty() {
        lines = cmd_lines(def);
    }
    let mut code_col = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .font_family(tokens::MONO)
        .text_size(px(11.5))
        .line_height(px(17.25))
        .text_color(pal.on_surface_var);
    if lines.len() <= 1 {
        code_col = code_col
            .whitespace_nowrap()
            .child(lines.first().cloned().unwrap_or_default());
    } else {
        code_col = code_col.flex().flex_col().gap(px(3.0));
        for (i, l) in lines.iter().enumerate() {
            code_col = code_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(8.0))
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(pal.p)
                            .child(if i == 0 {
                                ail_core::i18n::tr("主进程").to_string()
                            } else {
                                ail_core::tf!("进程 {}", i + 1)
                            }),
                    )
                    .child(div().min_w(px(0.0)).truncate().child(l.clone())),
            );
        }
    }
    let e_copy = entity.clone();
    let copy_text = lines.join("\n");
    let cmdbar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .mx(px(28.0))
        .mb(px(18.0))
        .px(px(14.0))
        .py(px(11.0))
        .radius(tokens::R_S)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(icons::icon("code", 16.0, pal.on_surface_dim))
        .child(code_col)
        .child(
            div()
                .id("btn-copy-cmd")
                .w(px(28.0))
                .h(px(28.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .radius(tokens::R_FULL)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface_3))
                .on_click(move |_, _, cx| {
                    let t = copy_text.clone();
                    cx.write_to_clipboard(arc_gpui::gpui_kit::ClipboardItem::new_string(t));
                    e_copy.update(cx, |root, cx| root.toast(ail_core::i18n::tr("命令已复制"), crate::shell::ToastLevel::Ok, cx)).ok();
                })
                .child(icons::icon("copy", 15.0, pal.on_surface_dim)),
        );

    // ---- 日志区
    let log_path = status
        .and_then(|s| s.log_path.clone())
        .or_else(|| def.logo_url.clone().filter(|_| false))
        .unwrap_or_else(|| {
            let p = ail_core::paths::AppPaths::from_exe().log_dir().join(format!("{}.log", def.id));
            p.to_string_lossy().to_string()
        });

    let e_open = entity.clone();
    let id_open = id.clone();
    let loghead = div()
        .w_full()
        .h(px(46.0))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .pl(px(16.0))
        .pr(px(10.0))
        .bg(pal.surface_1)
        .radius_top(tokens::R_M - 1.0)
        .border_b_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .flex_none()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.on_surface)
                .child(ail_core::i18n::tr("控制台")),
        )
        .child(div().flex_1())
        .child(
            div()
                .font_family(tokens::MONO)
                .text_size(px(10.5))
                .text_color(pal.on_surface_dim)
                .whitespace_nowrap()
                .max_w(px(560.0))
                .truncate()
                .child(log_path.clone()),
        )
        .child(widgets::icon_btn(
            &pal,
            "btn-open-log-folder",
            "folder",
            30.0,
            pal.on_surface_var,
            move |_, _, cx| {
                e_open.update(cx, |root, cx| root.open_log_folder(&id_open, cx)).ok();
            },
        ));
    let mut logbody = div()
        .id("log-scroll")
        .track_scroll(v.log_scroll)
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .pt(px(10.0))
        .pb(px(10.0))
        .font_family(tokens::MONO)
        .text_size(px(12.0))
        .line_height(px(19.8))
        .flex()
        .flex_col();

    if v.log_lines.is_empty() {
        let ph = if st == SvcState::Running {
            ail_core::tf!(
                "这个进程不是由启动器拉起的，所以没有输出可看。\n停止后从启动器重新启动，输出就会出现在这里。"
            )
        } else {
            ail_core::i18n::tr("等待输出…\n启动后这里会实时显示进程的 stdout 与 stderr。").to_string()
        };
        for seg in ph.split('\n') {
            logbody = logbody.child(
                div()
                .flex_none()
                    .px(px(18.0))
                    .font_family(tokens::FONT)
                    .text_size(px(12.5))
                    .line_height(px(21.9))
                    .text_color(pal.on_surface_dim)
                    .child(seg.to_string()),
            );
        }
    } else {
        for ln in v.log_lines.iter() {
            let kind = line_kind(&ln.text);
            let col = match kind {
                LineKind::Err => pal.err,
                LineKind::Sys => pal.p,
                LineKind::Normal => pal.on_surface_var,
            };
            logbody = logbody.child(
                div()
                .flex_none()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(14.0))
                    .px(px(16.0))
                    .py(px(1.0))
                    .text_color(col)
                    .hover(move |s| s.bg(pal.log_line))
                    .child(
                        div()
                            .w(px(58.0))
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(pal.on_surface_dim)
                            .opacity(0.62)
                            .child(ln.time.clone()),
                    )
                    .child(
                        div()
                            .w(px(38.0))
                            .flex_none()
                            .text_right()
                            .text_color(pal.on_surface_dim)
                            .opacity(0.5)
                            .child(ln.no.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(strip_ansi(&ln.text)),
                    ),
            );
        }
    }

    let logwrap = div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .mx(px(20.0))
        .mb(px(18.0))
        .radius(tokens::R_M)
        .bg(pal.log_bg)
        .border_1()
        .border_color(pal.outline_var)
        .p(px(1.0))
        .overflow_hidden()
        .child(loghead)
        .child(logbody);

    let _ = Hsla::default;
    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .child(svc_head)
        .child(cmdbar)
        .child(logwrap)
        .into_any_element()
}