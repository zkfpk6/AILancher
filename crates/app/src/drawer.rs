// 参数侧边抽屉（对齐 C# `#drawer`：主题色/图标、配置文件入口、基本/高级参数、附加参数/环境变量、AI 调参、保存覆盖）。

use ail_core::models::{FieldSpec, OverridesFile, ServiceOverride};
use arc_gpui::gpui_kit::component::input::InputState;
use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
use std::path::Path;
use std::time::Duration;
use arc_gpui::gpui_kit::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};

use crate::FluentBuilder;
use crate::icons;
use crate::shell::{Root, ToastLevel};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets::{self, BtnKind};
use crate::win_dialog;

pub const DW_ACCENT_HEX: &str = "dw:accentHex";
pub const DW_LOGO_URL: &str = "dw:logoUrl";
pub const DW_EXTRA_ARGS: &str = "dw:extraArgs";
pub const DW_EXTRA_ENV: &str = "dw:extraEnv";
pub const DW_AI_NOTES: &str = "dw:aiNotes";
pub const DW_EXE: &str = "dw:exe";
pub const DW_CWD: &str = "dw:cwd";
pub const DW_WEB: &str = "dw:web";

pub fn dw_field_key(key: &str) -> String {
    format!("dw:f:{key}")
}

pub fn find_ov<'a>(ovs: &'a OverridesFile, id: &str) -> Option<&'a ServiceOverride> {
    ovs.service(id)
}

pub fn put_ov(ovs: &mut OverridesFile, id: &str, ov: ServiceOverride) {
    ovs.put_service(id, ov);
}

/// 规范化 `#RRGGBB`：合法返回大写带 `#`，空或非法返回 `None`。
pub fn normalize_hex(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_start_matches('#').to_string();
    if s.len() == 3 {
        s = s.chars().flat_map(|c| [c, c]).collect();
    }
    if s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("#{}", s.to_uppercase()))
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct DrawerAiState {
    pub busy: bool,
    pub error: String,
    pub need_setup: bool,
    pub summary: String,
    pub changed: usize,
}

#[derive(Debug, Clone)]
pub struct DrawerState {
    pub svc_id: String,
    pub accent_mode: String,
    pub adv_open: bool,
    pub ai: DrawerAiState,
    pub save_status: Option<(bool, String)>,
}

/// 打开某服务的参数抽屉（输入框在首次 `render` 时用 window 惰性创建，避免重复 `open` 丢内容）。
pub fn open(root: &mut Root, id: &str, cx: &mut Context<Root>) {
    let Some(def) = root.defs.iter().find(|d| d.id == id).cloned() else {
        root.toast(ail_core::i18n::tr("未找到该服务的定义（可能已被刷新移除）"), ToastLevel::Error, cx);
        return;
    };
    uf::drop_prefix(root, "dw:");
    let ov = find_ov(&root.overrides, id).cloned().unwrap_or_default();
    let accent_mode = ov.accent_mode.clone().unwrap_or_else(|| "auto".into());
    root.drawer_gen = root.drawer_gen.wrapping_add(1);
    root.drawer_closing = false;
    root.drawer = Some(DrawerState {
        svc_id: def.id,
        accent_mode,
        adv_open: false,
        ai: DrawerAiState::default(),
        save_status: None,
    });
    cx.notify();
}

fn ensure_inputs(root: &mut Root, window: &mut Window, cx: &mut Context<Root>) {
    let Some(d) = root.drawer.as_ref() else { return };
    let sid = d.svc_id.clone();
    let Some(def) = root.defs.iter().find(|d| d.id == sid).cloned() else { return };
    let ov = find_ov(&root.overrides, &sid).cloned().unwrap_or_default();

    if root.inputs.get(DW_ACCENT_HEX).is_none() {
        let h = ov
            .accent
            .clone()
            .or_else(|| def.accent.clone())
            .and_then(|h| normalize_hex(&h))
            .unwrap_or_else(|| "#6750A4".into());
        uf::input_ent(root, DW_ACCENT_HEX, window, cx, &h, "#6750A4", false);
    }
    if root.inputs.get(DW_LOGO_URL).is_none() {
        let logo = ov.logo_url.clone().or_else(|| def.logo_url.clone()).unwrap_or_default();
        uf::input_ent(root, DW_LOGO_URL, window, cx, &logo, ail_core::i18n::tr("https://…/logo.png（留空自动获取）"), false);
    }
    let p0 = def.processes.first();
    if root.inputs.get(DW_EXE).is_none() {
        let exe = p0.map(|p| p.exe.clone()).unwrap_or_default();
        let cwd = def.cwd.clone().or_else(|| p0.and_then(|p| p.cwd.clone())).unwrap_or_default();
        let full = if !exe.is_empty() && !Path::new(&exe).is_absolute() && !cwd.is_empty() {
            format!("{}\\{}", cwd.trim_end_matches('\\'), exe)
        } else { exe };
        uf::input_ent(root, DW_EXE, window, cx, &full, ail_core::i18n::tr("可执行文件完整路径，例如 E:\\tools\\app\\app.exe"), false);
    }
    if root.inputs.get(DW_CWD).is_none() {
        let cwd = def.cwd.clone().or_else(|| p0.and_then(|p| p.cwd.clone())).unwrap_or_default();
        uf::input_ent(root, DW_CWD, window, cx, &cwd, ail_core::i18n::tr("工作目录（通常为安装目录）"), false);
    }
    if root.inputs.get(DW_WEB).is_none() {
        let web = def.web.clone().unwrap_or_default();
        uf::input_ent(root, DW_WEB, window, cx, &web, ail_core::i18n::tr("http://127.0.0.1:端口（可留空）"), false);
    }
    for f in &def.fields {
        let k = dw_field_key(&f.key);
        if root.inputs.get(&k).is_none() {
            let cur = ov
                .fields
                .get(&f.key)
                .and_then(|v| v.clone())
                .unwrap_or_else(|| f.default.clone().unwrap_or_default());
            let ph = f.default.as_deref().unwrap_or("");
            uf::input_ent(root, &k, window, cx, &cur, ph, f.kind == "password");
        }
    }
    if root.areas.get(DW_EXTRA_ARGS).is_none() {
        uf::area_ent(root, DW_EXTRA_ARGS, window, cx, &ov.extra_args.join("\n"), ail_core::i18n::tr("每行一个额外参数，如：--port\n3000"));
    }
    if root.areas.get(DW_EXTRA_ENV).is_none() {
        let s = ov.extra_env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        uf::area_ent(root, DW_EXTRA_ENV, window, cx, &s, ail_core::i18n::tr("每行一个环境变量，如：PORT=3000"));
    }
    if root.inputs.get(DW_AI_NOTES).is_none() {
        uf::input_ent(root, DW_AI_NOTES, window, cx, def.notes.as_deref().unwrap_or(""), ail_core::i18n::tr("补充说明（可选）：告诉 AI 这个服务想怎么跑"), false);
    }
}

fn set_owner_cb<F>(owner: &WeakEntity<Root>, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
where
    F: Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
{
    let ow = owner.clone();
    move |_ev, w, cx| {
        ow.update(cx, |r, rcx| f(r, w, rcx)).ok();
    }
}

pub fn render(
    root: &mut Root,
    pal: &Palette,
    entity: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> Option<AnyElement> {
    let st = root.drawer.clone()?;
    ensure_inputs(root, window, cx);
    let sid = st.svc_id.clone();
    let def = root.defs.iter().find(|d| d.id == sid).cloned()?;
    let ov = find_ov(&root.overrides, &sid).cloned().unwrap_or_default();
    let owner: WeakEntity<Root> = entity.clone();

    let eff_accent: Hsla = if st.accent_mode == "manual" {
        normalize_hex(&uf::val_of(root, cx, DW_ACCENT_HEX))
            .and_then(|h| tokens::parse_hex(&h))
            .map(tokens::c)
            .unwrap_or_else(|| crate::rail::svc_accent_ov(pal, &def, Some(&ov)))
    } else {
        crate::rail::svc_accent_ov(pal, &def, Some(&ov))
    };

    let (vw, vh) = root.viewport;
    let dw_w = 540.0_f32.min((vw * 0.5).max(420.0));
    let _ = vh;

    // 遮罩
    let scrim = div()
        .id("drawer-scrim")
        .absolute()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        // 遮罩始终铺满整个视口：面板本身不透明、绘制在遮罩之上；滑动过程中露出的区域也保持同亮度，
        // 不会出现“左暗右亮”的竖向接缝。
        .bg(tokens::alpha(tokens::c(0x000000), if pal.dark { 0.32 } else { 0.2 }))
        .on_click(set_owner_cb(&owner, |r, _w, cx| r.close_drawer(cx)));

    // ---------------- Head ----------------
    let logo_p = root.logo_path(&def.id, &def);
    let head_icon = uf::svc_glyph(&pal, logo_p.as_deref(), def.icon_or_default(), 42.0, 21.0, eff_accent);
    let accent_hex_now = normalize_hex(&uf::val_of(root, cx, DW_ACCENT_HEX)).unwrap_or_else(|| "#6750A4".into());
    let logo_url_now = uf::val_of(root, cx, DW_LOGO_URL);

    let mut head = div()
        .w_full()
        .flex_none()
        .px(px(22.0))
        .pt(px(20.0))
        .pb(px(14.0))
        .border_b_1()
        .border_color(pal.outline_var)
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(head_icon)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().text_size(px(16.5)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(ail_core::tf!("{} · 编辑参数", def.name)))
                        .child(widgets::pill(pal, ail_core::i18n::tr("用户配置"), pal.on_surface_dim, pal.surface_2, 10.5)),
                )
                .child(uf::desc_text(pal, if def.schema.is_some() {
                    ail_core::i18n::tr("只改当前用户的服务实例与参数覆盖（config/services + overrides.json），不改模板（Schema）；保存后重启服务生效。")
                } else {
                    ail_core::i18n::tr("只改当前服务的实例覆盖项，不动软件原始配置 JSON 与模板；保存后重启服务生效。")
                })),
        )
        .child(widgets::icon_btn(pal, "dw-close-x", "close", 32.0, pal.on_surface_var, set_owner_cb(&owner, |r, _w, cx| r.close_drawer(cx))));

    // ---------------- Body ----------------
    let mut body = div()
        .id("dw-scroll")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scrollbar()
        .px(px(22.0))
        .py(px(16.0))
        .flex()
        .flex_col();

    // 1. 主题色与图标卡片
    let mut top_card = card_box(&pal)
        .child(card_title(&pal, "appearance", ail_core::i18n::tr("服务主题色与图标"), ail_core::i18n::tr("左侧栏色点、详情页强调色与图标来源")))
        .child(uf::field_block(
            &pal,
            ail_core::i18n::tr("主题色模式"),
            Vec::new(),
            None,
            {
                let opts = vec![("auto".to_string(), ail_core::i18n::tr("自动取色").to_string()), ("manual".to_string(), ail_core::i18n::tr("手动指定").to_string())];
                let mut row = div().flex().gap(px(8.0));
                for (i, (val, label)) in opts.iter().enumerate() {
                    let sel = st.accent_mode == *val;
                    let v = val.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("dw-am-{i}")))
                            .px(px(14.0))
                            .py(px(7.0))
                            .radius(tokens::R_FULL)
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .bg(if sel { pal.p_c } else { pal.surface_2 })
                            .text_color(if sel { pal.on_p_c } else { pal.on_surface_var })
                            .border_1()
                            .border_color(if sel { pal.p } else { pal.outline_var })
                            .on_click(set_owner_cb(&owner, move |r, _w, cx| {
                                if let Some(d) = r.drawer.as_mut() { d.accent_mode = v.clone(); }
                                cx.notify();
                            }))
                            .child(label.clone()),
                    );
                }
                row.into_any_element()
            },
            Some(ail_core::i18n::tr("自动取色跟随图标主色；手动指定后立即预览，保存后写入 overrides.json。").into()),
        ));
    if st.accent_mode == "manual" {
        let mut hex_card = div()
            .w_full()
            .mb(px(14.0))
            .p(px(12.0))
            .radius(tokens::R_M)
            .bg(pal.surface)
            .border_1()
            .border_color(pal.outline_var)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(38.0))
                            .h(px(38.0))
                            .flex_none()
                            .radius(tokens::R_M)
                            .bg(eff_accent)
                            .border_1()
                            .border_color(pal.outline_var),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(&pal, &root.inputs[DW_ACCENT_HEX], true, 34.0, true)))
                    .child(widgets::btn(pal, BtnKind::Outlined, None, ail_core::i18n::tr("应用色值"), true, true, set_owner_cb(&owner, |_r, _w, cx| cx.notify()))),
            );
        let swatches: &[(&str, &str)] = &[
            (ail_core::i18n::tr("紫罗兰"), "#6750A4"), (ail_core::i18n::tr("海洋蓝"), "#0B57D0"), (ail_core::i18n::tr("翡翠绿"), "#146C2E"),
            (ail_core::i18n::tr("琥珀橙"), "#8F4C00"), (ail_core::i18n::tr("玫瑰红"), "#9E2A2B"), (ail_core::i18n::tr("岩灰蓝"), "#475569"),
        ];
        let mut sw_row = div().flex().flex_wrap().gap(px(8.0)).mt(px(10.0));
        for (i, (label, hex)) in swatches.iter().enumerate() {
            let hex_s = hex.to_string();
            let hclr = tokens::parse_hex(hex).map(tokens::c).unwrap_or(eff_accent);
            sw_row = sw_row.child(
                div()
                    .id(SharedString::from(format!("dw-sw-{i}")))
                    .px(px(10.0))
                    .py(px(5.0))
                    .radius(tokens::R_FULL)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .bg(if accent_hex_now.eq_ignore_ascii_case(hex) { pal.surface_3 } else { tokens::transparent() })
                    .text_color(pal.on_surface)
                    .border_1()
                    .border_color(pal.outline_var)
                    .on_click({
                        let ent = root.inputs[DW_ACCENT_HEX].clone();
                        set_owner_cb(&owner, move |_r, w, cx| {
                            ent.update(cx, |s, scx| s.set_value(hex_s.clone(), w, scx));
                            cx.notify();
                        })
                    })
                    .child(div().w(px(12.0)).h(px(12.0)).radius(tokens::R_FULL).bg(hclr))
                    .child(*label),
            );
        }
        hex_card = hex_card.child(sw_row);
        top_card = top_card.child(hex_card);
    }

    let logo_ent = root.inputs[DW_LOGO_URL].clone();
    let sid_logo = sid.clone();
    top_card = top_card.child(uf::field_block(
        &pal,
        ail_core::i18n::tr("自定义图标地址"),
        Vec::new(),
        None,
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(&pal, &logo_ent, true, 34.0, true)))
            .child(widgets::btn_id(
                &pal,
                "dw-logo-reload",
                BtnKind::Outlined,
                Some("refresh"),
                ail_core::i18n::tr("立即拉取"),
                true,
                true,
                set_owner_cb(&owner, move |r, w, cx| {
                    let u = uf::val_of(r, cx, DW_LOGO_URL);
                    let id_c = sid_logo.clone();
                    // 先落 overrides 里的 logoUrl 供 fetch_one 使用
                    let mut ovs = r.overrides.clone();
                    let mut ov2 = find_ov(&ovs, &id_c).cloned().unwrap_or_default();
                    ov2.logo_url = if u.trim().is_empty() { None } else { Some(u.trim().to_string()) };
                    put_ov(&mut ovs, &id_c, ov2);
                    r.overrides = ovs;
                    r.reload_logo(&id_c, &u, w, cx);
                }),
            ))
            .into_any_element(),
        Some(ail_core::tf!("支持 http(s) 图片链接或本地 PNG 路径；留空走默认来源。当前：{}", if logo_url_now.is_empty() { ail_core::i18n::tr("自动获取").to_string() } else { logo_url_now.clone() })),
    ));
    body = body.child(top_card);

    // 1.5 实例配置（当前用户）：可执行文件 / 工作目录 / 网页地址，写入 services/<id>.json，不改模板
    let exe_ent = root.inputs[DW_EXE].clone();
    let cwd_ent = root.inputs[DW_CWD].clone();
    let mut ic = card_box(&pal).child(card_title(&pal, "folder", ail_core::i18n::tr("实例配置（当前用户）"), ail_core::i18n::tr("只写入 config/services/<id>.json；不会修改模板（Schema）与其它用户的实例")));
    let exe_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(&pal, &exe_ent, true, 34.0, true)))
        .child(widgets::btn_id(&pal, "dw-pick-exe", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("选程序"), true, true, {
            set_owner_cb(&owner, move |r, _w, cx| {
                r.pick_path_async(DW_EXE.to_string(), false, ail_core::i18n::tr("选择服务可执行文件"), cx);
            })
        }));
    ic = ic.child(uf::field_block(
        &pal,
        ail_core::i18n::tr("可执行文件"),
        vec![uf::badge(&pal, "processes[0].exe", true, pal.on_surface_dim)],
        None,
        exe_row.into_any_element(),
        Some(ail_core::i18n::tr("本机安装的可执行文件完整路径；模板默认值或留空都可以在这里覆盖。").into()),
    ));
    let cwd_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(&pal, &cwd_ent, true, 34.0, true)))
        .child(widgets::btn_id(&pal, "dw-pick-cwd", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("选目录"), true, true, {
            set_owner_cb(&owner, move |r, _w, cx| {
                r.pick_path_async(DW_CWD.to_string(), true, ail_core::i18n::tr("选择服务工作目录"), cx);
            })
        }));
    ic = ic.child(uf::field_block(
        &pal,
        ail_core::i18n::tr("工作目录"),
        vec![uf::badge(&pal, "cwd", true, pal.on_surface_dim)],
        None,
        cwd_row.into_any_element(),
        Some(ail_core::i18n::tr("服务启动时的工作目录；相对路径的参数与配置文件都会基于它解析。").into()),
    ));
    let web_now = ail_core::web::effective_url(&def, Some(&ov)).unwrap_or_default();
    ic = ic.child(uf::field_block(
        &pal,
        ail_core::i18n::tr("网页地址（只读）"),
        vec![uf::badge(&pal, "web", true, pal.on_surface_dim)],
        None,
        div()
            .w_full()
            .min_h(px(34.0))
            .px(px(10.0))
            .py(px(7.0))
            .flex()
            .items_center()
            .radius(tokens::R_S)
            .bg(pal.surface_2)
            .border_1()
            .border_color(pal.outline_var)
            .font_family(tokens::MONO)
            .text_size(px(12.0))
            .text_color(if web_now.is_empty() { pal.on_surface_dim } else { pal.on_surface })
            .overflow_hidden()
            .child(if web_now.is_empty() { ail_core::i18n::tr("未配置（支持 Web 的服务由「启动参数」最上方的地址与端口自动生成）").to_string() } else { web_now.clone() })
            .into_any_element(),
        Some(ail_core::i18n::tr("只做展示，不可编辑：支持 Web 的服务由启动参数最上方的地址 + 端口自动计算；模板未定义 Web 门面时显示已有地址。").into()),
    ));
    body = body.child(ic);

    // 2. 配置文件卡片（模板未预置时也可管理/新增用户配置）
    let cfgs = ail_core::svcgen::merged_config_files(&def, Some(&ov));
    let mut cc = card_box(&pal).child(card_title(&pal, "code", ail_core::i18n::tr("配置文件"), ail_core::i18n::tr("在弹窗里按 Schema 表单或原始 JSON 编辑（自动备份 .bak.json）；只属于当前服务实例，模板预置与新增配置都可删除")));
    {
        let sid_add = sid.clone();
        cc = cc.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .pb(px(6.0))
                .child(widgets::btn_id(&pal, "dw-cfg-add", BtnKind::Tonal, Some("plus"), ail_core::i18n::tr("新增配置"), true, true, set_owner_cb(&owner, move |r, w, cx| r.open_config_modal(&sid_add, "", w, cx)))),
        );
    }
    if cfgs.is_empty() {
        cc = cc.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(div().flex_1().min_w(px(0.0)).text_size(px(12.0)).line_height(px(18.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("模板没有预置配置文件。点击上方「新增配置」把某个 JSON 文件纳入表单 / 源码编辑。"))),
        );
    }
    {
        for (i, cf) in cfgs.iter().enumerate() {
            let ck = cf.key.clone();
            let sid_cfg = sid.clone();
            cc = cc.child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(if i == 0 { tokens::transparent() } else { pal.outline_var })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(div().text_size(px(13.0)).font_weight(FontWeight::MEDIUM).text_color(pal.on_surface).overflow_hidden().whitespace_nowrap().child(cf.label.clone()))
                            .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).overflow_hidden().whitespace_nowrap().child(cf.path.clone())),
                    )
                    .child(
                        div().flex_none().child(widgets::btn_id(
                            &pal,
                            format!("dw-cfg-{i}"),
                            BtnKind::Tonal,
                            Some("edit"),
                            ail_core::i18n::tr("编辑配置"),
                            true,
                            true,
                            set_owner_cb(&owner, move |r, w, cx| {
                                r.open_config_modal(&sid_cfg, &ck, w, cx);
                            }),
                        )),
                    ),
            );
        }
        body = body.child(cc);
    }

    // 3. 参数（基本 + 高级折叠）
    let web_fields: Vec<&FieldSpec> = match def.web_access.as_ref() {
        Some(acc) => {
            let mut v: Vec<&FieldSpec> = Vec::new();
            if let Some(k) = acc.host_field.as_deref() {
                if let Some(f) = def.fields.iter().find(|f| f.key.eq_ignore_ascii_case(k)) {
                    v.push(f);
                }
            }
            if let Some(k) = acc.port_field.as_deref() {
                if let Some(f) = def.fields.iter().find(|f| f.key.eq_ignore_ascii_case(k)) {
                    if !v.iter().any(|x| x.key.eq_ignore_ascii_case(&f.key)) {
                        v.push(f);
                    }
                }
            }
            v
        }
        None => Vec::new(),
    };
    let is_web_field = |f: &FieldSpec| web_fields.iter().any(|w| w.key.eq_ignore_ascii_case(&f.key));
    let rest_fields: Vec<&FieldSpec> = def.fields.iter().filter(|f| !is_web_field(f)).collect();
    let basics: Vec<&FieldSpec> = rest_fields.iter().copied().filter(|f| f.group != "advanced").collect();
    let advs: Vec<&FieldSpec> = rest_fields.iter().copied().filter(|f| f.group == "advanced").collect();

    let mut pc = card_box(&pal).child(card_title(&pal, "sliders", ail_core::i18n::tr("启动参数"), ail_core::i18n::tr("字段定义来自服务模板（Schema）；这里填的值只属于当前用户，留空表示不传该参数")));
    if !web_fields.is_empty() {
        pc = pc.child(
            div()
                .w_full()
                .mb(px(6.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.p)
                .child(ail_core::i18n::tr("Web 访问 · 地址与端口（置顶统一管理）")),
        );
        for (i, f) in web_fields.iter().enumerate() {
            pc = pc.child(render_field(&pal, root, f, 1000 + i, &owner, cx));
        }
        pc = pc.child(div().w_full().h(px(1.0)).my(px(8.0)).bg(pal.outline_var));
    }
    for (i, f) in basics.iter().enumerate() {
        pc = pc.child(render_field(&pal, root, f, i, &owner, cx));
    }
    if !advs.is_empty() {
        let open = st.adv_open;
        pc = pc.child(
            div()
                .id("dw-adv-toggle")
                .w_full()
                .my(px(8.0))
                .px(px(12.0))
                .py(px(10.0))
                .radius(tokens::R_M)
                .bg(pal.surface_2)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .on_click(set_owner_cb(&owner, move |r, _w, cx| {
                    if let Some(d) = r.drawer.as_mut() { d.adv_open = !open; }
                    cx.notify();
                }))
                .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(ail_core::tf!("高级参数（{} 项）", advs.len())))
                .child(icons::icon(if open { "chevron_up" } else { "chevron_down" }, 16.0, pal.on_surface_var)),
        );
        if open {
            for (i, f) in advs.iter().enumerate() {
                pc = pc.child(render_field(&pal, root, f, basics.len() + i, &owner, cx));
            }
        }
    }
    body = body.child(pc);

    // 4. 附加参数与环境变量
    let mut ec = card_box(&pal).child(card_title(&pal, "terminal", ail_core::i18n::tr("附加参数与环境变量"), ail_core::i18n::tr("直接追加到主进程命令行与环境（支持 %ENV% 变量展开）")));
    if let Some(ent) = root.areas.get(DW_EXTRA_ARGS).cloned() {
        ec = ec.child(uf::field_block(&pal, ail_core::i18n::tr("额外命令行参数"), vec![uf::badge(&pal, "EXTRA ARGS", true, pal.on_surface_dim)], None, uf::render_area(&pal, &ent, 96.0, true), Some(ail_core::i18n::tr("每行一项，保持原样拼接到进程参数末尾（不会重复服务自带 args）。").into())));
    }
    if let Some(ent) = root.areas.get(DW_EXTRA_ENV).cloned() {
        ec = ec.child(uf::field_block(&pal, ail_core::i18n::tr("额外环境变量"), vec![uf::badge(&pal, "EXTRA ENV", true, pal.on_surface_dim)], None, uf::render_area(&pal, &ent, 96.0, true), Some(ail_core::i18n::tr("每行 KEY=VALUE，覆盖同名环境变量。").into())));
    }
    body = body.child(ec);

    // 5. AI 调参
    let notes_ent = root.inputs.get(DW_AI_NOTES).cloned();
    body = body.child(render_ai_box(&pal, &def, &st, &owner, notes_ent));

    // 6. 保存状态
    if let Some((ok, msg)) = &st.save_status {
        body = body.child(
            div()
                .w_full()
                .mb(px(14.0))
                .px(px(14.0))
                .py(px(10.0))
                .radius(tokens::R_M)
                .bg(if *ok { tokens::mix(pal.ok, pal.surface, 14.0) } else { tokens::mix(pal.err, pal.surface, 14.0) })
                .text_size(px(12.5))
                .text_color(if *ok { pal.ok } else { pal.err })
                .child(msg.clone()),
        );
    }

    // ---------------- Foot ----------------
    let cur_cmd = ail_core::command::build(&def, find_ov(&root.overrides, &sid)).display();
    let foot = div()
        .w_full()
        .flex_none()
        .px(px(22.0))
        .py(px(14.0))
        .border_t_1()
        .border_color(pal.outline_var)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("当前已保存命令预览：")))
                .child(div().font_family(tokens::MONO).text_size(px(11.5)).text_color(pal.on_surface_var).whitespace_normal().line_clamp(2).child(if cur_cmd.is_empty() { "—".to_string() } else { cur_cmd })),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(widgets::btn_id(&pal, "dw-foot-cancel", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), true, true, set_owner_cb(&owner, |r, _w, cx| r.close_drawer(cx))))
                .child(widgets::btn_id(&pal, "dw-foot-save", BtnKind::Filled, Some("check"), ail_core::i18n::tr("保存参数"), true, true, {
                    let sid_s = sid.clone();
                    set_owner_cb(&owner, move |r, w, cx| r.save_drawer(&sid_s, w, cx))
                })),
        );

    let closing = root.drawer_closing;
    let dgen = root.drawer_gen;
    let panel = div()
        .id("drawer-panel")
        .occlude()
        .absolute()
        .top(px(0.0))
        .left(px(vw - dw_w))
        .h_full()
        .w(px(dw_w))
        .flex()
        .flex_col()
        .bg(pal.surface)
        .border_l_1()
        .border_color(pal.outline_var)
        .shadow_lg()
        .child(head)
        .child(body)
        .child(foot);

    // 只做纯位移（left），不把面板整体做半透明，避免滑入时透出底下的卡片/表格而“穿帮”；
    // 关闭时沿用同一动画轨道反向播放，结束后再由 close_drawer 清掉状态。
    let panel_el: AnyElement = if crate::tokens::anim_enabled() {
        let key = SharedString::from(format!("drawer-slide-{dgen}-{}", if closing { "out" } else { "in" }));
        panel
            .with_animation(
                key,
                Animation::new(Duration::from_millis(230)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                move |el, delta| {
                    let d = if closing { 1.0 - delta } else { delta };
                    el.left(px(vw - dw_w * d)).opacity(1.0)
                },
            )
            .into_any_element()
    } else {
        panel.into_any_element()
    };

    let scrim_el: AnyElement = if crate::tokens::anim_enabled() {
        let key = SharedString::from(format!("drawer-scrim-{dgen}-{}", if closing { "out" } else { "in" }));
        scrim
            .with_animation(
                key,
                Animation::new(Duration::from_millis(230)).with_easing(|t| t * t * (3.0 - 2.0 * t)),
                move |el, delta| {
                    let d = if closing { 1.0 - delta } else { delta };
                    el.opacity(d)
                },
            )
            .into_any_element()
    } else {
        scrim.into_any_element()
    };

    Some(
        div()
            .absolute()
            .inset_0()
            .w_full()
            .h_full()
            .overflow_hidden()
            .child(scrim_el)
            .child(panel_el)
            .into_any_element(),
    )
}

fn card_box(pal: &Palette) -> arc_gpui::gpui_kit::Div {
    div()
        .w_full()
        .mb(px(16.0))
        .p(px(16.0))
        .radius(tokens::R_L)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
}

fn card_title(pal: &Palette, icon: &str, title: &str, sub: &str) -> AnyElement {
    div()
        .w_full()
        .mb(px(14.0))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icons::icon(icon, 17.0, pal.p))
                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(title.to_string())),
        )
        .child(uf::desc_text(pal, sub))
        .into_any_element()
}

fn field_badges(pal: &Palette, f: &FieldSpec) -> Vec<AnyElement> {
    let mut b = Vec::new();
    if let Some(a) = f.arg.as_ref().filter(|s| !s.trim().is_empty()) {
        b.push(uf::arg_badge(pal, &format!("ARG {a}")));
    }
    if let Some(e) = f.env.as_ref().filter(|s| !s.trim().is_empty()) {
        b.push(uf::badge(pal, &format!("ENV {e}"), true, pal.p));
    }
    if f.flag_only {
        b.push(uf::badge(pal, "FLAG", true, pal.on_surface_dim));
    }
    if f.multi {
        b.push(uf::badge(pal, "MULTI", true, pal.on_surface_dim));
    }
    b
}

fn render_field(pal: &Palette, root: &mut Root, f: &FieldSpec, idx: usize, owner: &WeakEntity<Root>, cx: &App) -> AnyElement {
    let k = dw_field_key(&f.key);
    let Some(ent) = root.inputs.get(&k).cloned() else { return div().into_any_element() };
    let cur_val = uf::val_of(root, cx, &k);
    badges_and_control(pal, f, idx, &ent, cur_val, &k, cx, owner)
}

fn badges_and_control(
    pal: &Palette,
    f: &FieldSpec,
    idx: usize,
    ent: &arc_gpui::gpui_kit::Entity<InputState>,
    cur: String,
    _k: &str,
    cx: &App,
    owner: &WeakEntity<Root>,
) -> AnyElement {
    let badges = field_badges(pal, f);
    match f.kind.as_str() {
        "bool" => {
            let on = matches!(cur.as_str(), "true" | "1" | "yes");
            let e2 = ent.clone();
            uf::switch_card(
                pal,
                &format!("dw-bool-{idx}"),
                &f.label,
                badges,
                f.desc.as_deref().unwrap_or(""),
                on,
                set_owner_cb(owner, move |_r, w, cx| {
                    e2.update(cx, |s, scx| s.set_value(if on { "false".to_string() } else { "true".to_string() }, w, scx));
                    cx.notify();
                }),
            )
        }
        "password" => {
            uf::field_block(pal, &f.label, badges, f.unit.clone(), uf::render_password(pal, ent, 34.0, cx), f.desc.clone())
        }
        "select" => {
            let opts = f.options.clone().unwrap_or_default();
            let control = if opts.is_empty() {
                uf::render_input(pal, ent, true, 34.0, true)
            } else {
                uf::input_option_pills(pal, &opts, &cur, ent.clone(), owner, &format!("dw-sel-{idx}"))
            };
            uf::field_block(pal, &f.label, badges, f.unit.clone(), control, f.desc.clone())
        }
        "path" | "folder" => {
            let is_folder = f.kind == "folder";
            let label = if is_folder { ail_core::i18n::tr("选目录") } else { ail_core::i18n::tr("浏览") };
            let ctl = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, ent, true, 34.0, true)))
                .child({
                    let ow_browse = owner.clone();
                    let key = _k.to_string();
                    let title: String = if is_folder { ail_core::i18n::tr("选择目录") } else { ail_core::i18n::tr("选择文件") }.into();
                    widgets::btn(pal, BtnKind::Outlined, Some("folder"), label, true, true, move |_ev, _w, cx| {
                        // 原生对话框在后台线程弹出（jobs::pick_path_async），避免 UI 线程同步跑 COM 消息泵导致崩溃。
                        let key = key.clone();
                        let title = title.clone();
                        ow_browse.update(cx, |r, rcx| r.pick_path_async(key, is_folder, &title, rcx)).ok();
                    })
                })
                .into_any_element();
            uf::field_block(pal, &f.label, badges, f.unit.clone(), ctl, f.desc.clone())
        }
        _ => uf::field_block(pal, &f.label, badges, f.unit.clone(), uf::render_input(pal, ent, f.kind == "number", 34.0, true), f.desc.clone()),
    }
}

fn render_ai_box(
    pal: &Palette,
    def: &ail_core::models::ServiceDef,
    st: &DrawerState,
    owner: &WeakEntity<Root>,
    notes_ent: Option<arc_gpui::gpui_kit::Entity<InputState>>,
) -> AnyElement {
    let ai = &st.ai;
    let id_c = def.id.clone();
    let mut b = div()
        .w_full()
        .mb(px(12.0))
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(tokens::mix(pal.p_c, pal.surface_1, 45.0))
        .border_1()
        .border_color(tokens::mix(pal.p, tokens::transparent(), 50.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(icons::icon("spark", 17.0, pal.p))
                        .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(ail_core::i18n::tr("AI 分析调参"))),
                )
                .child(widgets::btn_id(
                    pal,
                    "dw-ai-run",
                    BtnKind::Filled,
                    Some("spark"),
                    if ai.busy { ail_core::i18n::tr("正在分析…") } else { ail_core::i18n::tr("AI 分析") },
                    true,
                    !ai.busy,
                    set_owner_cb(owner, move |r, _w, cx| r.run_drawer_ai(&id_c, cx)),
                )),
        )
        .child(uf::desc_text(pal, ail_core::i18n::tr("把当前参数与附加参数一起交给 AI，结合服务文档给出优化建议并自动回填到表单（确认后再保存）。")));

    if let Some(ne) = notes_ent {
        b = b.child(div().mt(px(10.0)).child(uf::field_block(pal, ail_core::i18n::tr("给 AI 的补充说明"), Vec::new(), None, uf::render_input(pal, &ne, false, 34.0, true), Some(ail_core::i18n::tr("例如：主要跑本地推理，优先省显存、允许慢一点。").to_string()))));
    }
    if ai.need_setup {
        b = b.child(
            div()
                .mt(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(div().flex_1().child(uf::alert(pal, "warn", ail_core::i18n::tr("尚未配置 AI 节点"), ail_core::i18n::tr("请先到 设置 → AI 助手 配置节点与密钥。"))))
                .child(widgets::btn(pal, BtnKind::Tonal, Some("settings"), ail_core::i18n::tr("去设置 AI"), true, true, set_owner_cb(owner, |r, _w, cx| {
                    r.close_drawer(cx);
                    r.open_settings_tab("ai", cx);
                }))),
        );
    }
    if !ai.error.is_empty() {
        b = b.child(div().mt(px(10.0)).child(uf::alert(pal, "err", ail_core::i18n::tr("AI 调参失败"), &ai.error)));
    }
    if !ai.summary.is_empty() {
        b = b.child(div().mt(px(10.0)).child(uf::alert(pal, "ok", &ail_core::tf!("AI 建议（已回填 {} 项）", ai.changed), &ai.summary)));
    }
    b.into_any_element()
}
