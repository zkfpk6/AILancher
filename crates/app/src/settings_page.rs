use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
// 设置屏（独立页）：7 个左侧分组与 C# `SETTINGS_TABS` 完全对应。

use crate::FluentBuilder;

use ail_core::{ai, autostart};
use arc_gpui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};

use crate::icons;
use crate::modals::Modal;
use crate::shell::VERSION;
use crate::shell::{Root, ToastLevel};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets::{self, BtnKind};

const SET_EDGE: &str = "set:edgePath";
const SET_PROXY_URL: &str = "set:proxyUrl";
const SET_GH_TOKEN: &str = "set:githubToken";
const SET_AI_BASE: &str = "set:aiBaseUrl";
const SET_AI_KEY: &str = "set:aiApiKey";
const SET_AI_MODEL: &str = "set:aiModel";
const SET_SH_MAX: &str = "set:sampleHistoryMax";
const SET_SH_THRESHOLD: &str = "set:sampleHistoryThreshold";
const SET_LOG_DAYS: &str = "set:logRetentionDays";
const SET_MEM_KEEP: &str = "set:memoryKeepProcesses";
const SET_AI_PROMPT: &str = "set:aiPrompt";
const SET_AI_EDIT: &str = "set:aiEditPrompt";
const SET_TF_BG: &str = "set:tfBg";
const SET_TF_TEXT: &str = "set:tfText";
const SET_TF_UP: &str = "set:tfUp";
const SET_TF_DOWN: &str = "set:tfDown";

fn tabs() -> [(&'static str, &'static str, &'static str, &'static str); 8] {
    [
        ("appearance", ail_core::i18n::tr("外观"), ail_core::i18n::tr("明暗、配色、语言与动效"), "palette"),
        ("window", ail_core::i18n::tr("窗口与托盘"), ail_core::i18n::tr("关闭行为与默认浏览器"), "windows"),
        ("network", ail_core::i18n::tr("网络与启动"), ail_core::i18n::tr("代理、GitHub Token 与镜像站、开机启动"), "network"),
        ("ai", ail_core::i18n::tr("AI 分析"), ail_core::i18n::tr("新增、编辑与调参的智能分析"), "spark"),
        ("logs", ail_core::i18n::tr("日志与采样"), ail_core::i18n::tr("采样历史、上限与日志保留"), "history"),
        ("memory", ail_core::i18n::tr("内存释放"), ail_core::i18n::tr("一键释放时保留的关键进程白名单"), "memory"),
        ("files", ail_core::i18n::tr("配置文件"), ail_core::i18n::tr("服务模板、实例与热刷新"), "folder"),
        ("about", ail_core::i18n::tr("关于"), ail_core::i18n::tr("版本与更新日志"), "info"),
    ]
}

fn populate_settings_inputs(root: &mut Root, window: &mut Window, cx: &mut Context<Root>) {
    let s = root.settings_draft.clone();
    let put = |root: &mut Root, k: &str, v: &str, ph: &str, m: bool, window: &mut Window, cx: &mut Context<Root>| {
        uf::input_ent(root, k, window, cx, v, ph, m);
        uf::set_input(root, k, v, window, cx);
    };
    put(root, SET_EDGE, s.edge_path.as_deref().unwrap_or(""), ail_core::i18n::tr("留空则自动查找 Microsoft Edge"), false, window, cx);
    put(root, SET_PROXY_URL, s.proxy_url.as_deref().unwrap_or(""), "http://127.0.0.1:7890", false, window, cx);
    put(root, SET_GH_TOKEN, s.github_token.as_deref().unwrap_or(""), ail_core::i18n::tr("ghp_… 或 github_pat_…（留空 = 匿名访问）"), true, window, cx);
    put(root, SET_AI_BASE, s.ai_base_url.as_deref().unwrap_or(""), "http://127.0.0.1:5000/v1", false, window, cx);
    put(root, SET_AI_KEY, s.ai_api_key.as_deref().unwrap_or(""), ail_core::i18n::tr("本地无鉴权节点可留空"), true, window, cx);
    put(root, SET_AI_MODEL, s.ai_model.as_deref().unwrap_or(""), ail_core::i18n::tr("例如 Muse-Glimmer-1.5-30B-Unbound / gpt-4o-mini"), false, window, cx);
    put(root, SET_SH_MAX, &s.sample_history_max.to_string(), "0", false, window, cx);
    put(root, SET_SH_THRESHOLD, &s.sample_history_threshold.to_string(), "90", false, window, cx);
    put(root, SET_LOG_DAYS, &s.log_retention_days.to_string(), "30", false, window, cx);
    put(root, SET_TF_BG, &s.traffic_custom.bg, "#1E2026", false, window, cx);
    put(root, SET_TF_TEXT, &s.traffic_custom.text, "#D7DAE2", false, window, cx);
    put(root, SET_TF_UP, &s.traffic_custom.up, "#F2A93B", false, window, cx);
    put(root, SET_TF_DOWN, &s.traffic_custom.down, "#56D99A", false, window, cx);

    let p1 = s.ai_prompt.as_deref().filter(|p| !p.trim().is_empty()).unwrap_or(ai::DEFAULT_PROMPT);
    uf::area_ent(root, SET_AI_PROMPT, window, cx, p1, ail_core::i18n::tr("新增服务提示词模板"));
    uf::set_area(root, SET_AI_PROMPT, p1, window, cx);
    let p2 = s.ai_edit_prompt.as_deref().filter(|p| !p.trim().is_empty()).unwrap_or(ai::DEFAULT_EDIT_PROMPT);
    uf::area_ent(root, SET_AI_EDIT, window, cx, p2, ail_core::i18n::tr("编辑 / 调参提示词模板"));
    uf::set_area(root, SET_AI_EDIT, p2, window, cx);
    let mem = s.memory_keep_processes.join("\n");
    uf::area_ent(root, SET_MEM_KEEP, window, cx, &mem, ail_core::i18n::tr("每行一个进程名，不含 .exe，例如 doubao"));
    uf::set_area(root, SET_MEM_KEEP, &mem, window, cx);
}

/// 切换语言后刷新设置页输入框（保留用户已输入的值，只更新占位符文案）。
fn refresh_settings_inputs_for_lang(root: &mut Root, window: &mut Window, cx: &mut Context<Root>) {
    let input_keys = [
        SET_EDGE, SET_PROXY_URL, SET_GH_TOKEN, SET_AI_BASE, SET_AI_KEY, SET_AI_MODEL,
        SET_SH_MAX, SET_SH_THRESHOLD, SET_LOG_DAYS, SET_TF_BG, SET_TF_TEXT, SET_TF_UP, SET_TF_DOWN,
    ];
    let vals: Vec<(&'static str, String)> = input_keys
        .iter()
        .map(|k| (*k, uf::val_of(root, cx, k)))
        .collect();
    let area_keys = [SET_AI_PROMPT, SET_AI_EDIT, SET_MEM_KEEP];
    let areas: Vec<(&'static str, String)> = area_keys
        .iter()
        .map(|k| (*k, uf::area_val(root, cx, k)))
        .collect();
    root.inputs.clear();
    root.areas.clear();
    populate_settings_inputs(root, window, cx);
    for (k, v) in vals {
        uf::set_input(root, k, &v, window, cx);
    }
    for (k, v) in areas {
        uf::set_area(root, k, &v, window, cx);
    }
}

pub fn render(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    if !root.settings_inputs_loaded {
        populate_settings_inputs(root, window, cx);
        root.settings_inputs_loaded = true;
    }
    let cur_tab = if tabs().iter().any(|t| t.0 == root.settings_tab.as_str()) {
        root.settings_tab.clone()
    } else {
        "appearance".into()
    };

    // ---------------- 顶栏
    let top = div()
        .flex_none()
        .w_full()
        .px(px(28.0))
        .pt(px(20.0))
        .pb(px(16.0))
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD)
                        .child(ail_core::i18n::tr("设置")),
                )
                .child(
                    div()
                        .mt(px(3.0))
                        .text_size(px(12.5))
                        .text_color(pal.on_surface_dim)
                        .child(ail_core::i18n::tr("外观、行为与扩展能力 · 修改只在点击「保存设置」后写入")),
                ),
        )
        .child(widgets::icon_btn(pal, "settings-close-x", "close", 34.0, pal.on_surface_var, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, cx| r.cancel_settings(cx)).ok();
            }
        }));

    // ---------------- 左侧分组 nav
    let mut nav = div()
        .w(px(248.0))
        .flex_none()
        .h_full()
        .px(px(12.0))
        .py(px(14.0))
        .border_r_1()
        .border_color(pal.outline_var)
        .flex()
        .flex_col()
        .gap(px(4.0));
    for (id, label, desc, icon) in tabs() {
        let active = cur_tab == id;
        let tab_id = id.to_string();
        let ow = owner.clone();
        nav = nav.child(
            div()
                .id(SharedString::from(format!("set-tab-{id}")))
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .radius(tokens::R_M)
                .flex()
                .items_center()
                .gap(px(11.0))
                .cursor_pointer()
                .bg(if active { pal.p_c } else { tokens::transparent() })
                .text_color(if active { pal.on_p_c } else { pal.on_surface_var })
                .when(!active, |e| e.hover(move |s| s.bg(pal.surface_2)))
                .on_click(move |_ev, _w, cx| {
                    ow_tab(&ow, &tab_id, cx);
                })
                .child(icons::icon(icon, 18.0, if active { pal.on_p_c } else { pal.on_surface_dim }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .child(
                            div()
                                .mt(px(1.0))
                                .text_size(px(11.0))
                                .text_color(if active { pal.on_p_c } else { pal.on_surface_dim })
                                .opacity(0.85)
                                .truncate()
                                .child(desc),
                        ),
                ),
        );
    }

    // ---------------- 右侧内容
    let all_tabs = tabs();
    let tab_info = all_tabs.iter().find(|t| t.0 == cur_tab).copied().unwrap_or(all_tabs[0]);
    let mut body = div()
        .id("set-body-scroll")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scrollbar()
        .px(px(30.0))
        .py(px(22.0));

    body = body.child(div().w_full().flex_none().child(
        div()
            .mb(px(18.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.p)
                    .child(icons::icon(tab_info.3, 14.0, pal.p))
                    .child(ail_core::i18n::tr("设置")),
            )
            .child(
                div()
                    .mt(px(3.0))
                    .text_size(px(19.0))
                    .font_weight(FontWeight::BOLD)
                    .child(tab_info.1),
            )
            .child(
                div()
                    .mt(px(3.0))
                    .text_size(px(12.5))
                    .text_color(pal.on_surface_dim)
                    .child(tab_info.2),
            ),
    ));

    let content = match cur_tab.as_str() {
        "window" => tab_window(root, pal, owner, window, cx),
        "network" => tab_network(root, pal, owner, window, cx),
        "ai" => tab_ai(root, pal, owner, window, cx),
        "logs" => tab_logs(root, pal, owner, window, cx),
        "memory" => tab_memory(root, pal, owner, window, cx),
        "files" => tab_files(root, pal, owner),
        "about" => tab_about(root, pal, owner),
        _ => tab_appearance(root, pal, owner),
    };
    body = body.child(div().w_full().flex_none().child(content));

    let right = div().flex_1().min_w(px(0.0)).min_h(px(0.0)).h_full().flex().flex_col().child(body);

    // ---------------- 底栏
    let foot = div()
        .flex_none()
        .w_full()
        .px(px(24.0))
        .py(px(14.0))
        .border_t_1()
        .border_color(pal.outline_var)
        .bg(pal.surface_1)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(widgets::btn_id(&pal, "set-quit-app", BtnKind::Text, Some("exit"), ail_core::i18n::tr("退出 AILancher"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, cx| r.request_exit(cx)).ok();
            }
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .mr(px(8.0))
                        .text_size(px(11.5))
                        .text_color(pal.on_surface_dim)
                        .child(ail_core::i18n::tr("更改会先保存在草稿里，点「保存设置」后生效")),
                )
                .child(widgets::btn_id(&pal, "set-cancel-btn", BtnKind::Outlined, None, ail_core::i18n::tr("取消"), false, true, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, cx| r.cancel_settings(cx)).ok();
                    }
                }))
                .child(widgets::btn_id(&pal, "set-save-btn", BtnKind::Filled, Some("check"), ail_core::i18n::tr("保存设置"), false, true, {
                    let ow = owner.clone();
                    move |_ev, w, cx| {
                        ow.update(cx, |r, cx| r.save_settings_full(w, cx)).ok();
                    }
                })),
        );

    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top)
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_row()
                .child(nav)
                .child(right),
        )
        .child(foot)
        .into_any_element()
}

fn ow_tab(owner: &WeakEntity<Root>, tab: &str, cx: &mut App) {
    let t = tab.to_string();
    owner.update(cx, move |r, cx| {
        r.settings_tab = t;
        cx.notify();
    })
    .ok();
}

fn toggle_draft(owner: &WeakEntity<Root>, key: &'static str) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let ow = owner.clone();
    move |_ev, _w, cx| {
        let k = key;
        ow.update(cx, |r, cx| {
            match k {
                "reduce_animations" => {
                    r.settings_draft.reduce_animations = !r.settings_draft.reduce_animations;
                    crate::tokens::set_anim_enabled(!r.settings_draft.reduce_animations);
                }
                "minimizeToTray" => r.settings_draft.minimize_to_tray = !r.settings_draft.minimize_to_tray,
                "confirmQuit" => r.settings_draft.confirm_quit = !r.settings_draft.confirm_quit,
                "trafficOverlay" => r.toggle_traffic_float_draft(cx),
                "autoStart" => r.settings_draft.auto_start = !r.settings_draft.auto_start,
                "autoCheckSelfUpdate" => r.settings_draft.auto_check_self_update = !r.settings_draft.auto_check_self_update,
                "githubMirrorEnabled" => r.settings_draft.github_mirror_enabled = !r.settings_draft.github_mirror_enabled,
                "sampleHistoryEnabled" => r.settings_draft.sample_history_enabled = !r.settings_draft.sample_history_enabled,
                _ => {}
            }
            cx.notify();
        })
        .ok();
    }
}

fn path_card(pal: &Palette, label: &str, path: &str, desc: &str) -> AnyElement {
    div()
        .w_full()
        .mb(px(10.0))
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .child(label.to_string()),
        )
        .child(
            div()
                .mt(px(4.0))
                .font_family(tokens::MONO)
                .text_size(px(12.0))
                .text_color(pal.p)
                .child(path.to_string()),
        )
        .child(uf::desc_text(pal, desc))
        .into_any_element()
}

fn tab_appearance(root: &Root, pal: &Palette, owner: &WeakEntity<Root>) -> AnyElement {
    let cur_theme = root.settings_draft.theme.clone();
    let mut seg = div()
        .flex()
        .gap(px(4.0))
        .p(px(3.0))
        .radius(tokens::R_FULL)
        .bg(pal.surface_2)
        .w_full();
    for (tv, label) in [("light", ail_core::i18n::tr("浅色")), ("dark", ail_core::i18n::tr("深色")), ("system", ail_core::i18n::tr("跟随系统"))] {
        let active = cur_theme == tv;
        let tv_s = tv.to_string();
        let ow = owner.clone();
        seg = seg.child(
            div()
                .id(SharedString::from(format!("set-theme-{tv}")))
                .flex_1()
                .h(px(30.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .on_click(move |_ev, _w, cx| {
                    let v = tv_s.clone();
                    ow.update(cx, |r, cx| {
                        r.settings_draft.theme = v.clone();
                        r.settings.theme = v;
                        cx.notify();
                    })
                    .ok();
                })
                .child(label),
        );
    }

    // 语言切换（中 / 英，点击立即预览并写入设置）
    let cur_lang = ail_core::i18n::normalize_lang(&root.settings_draft.language).to_string();
    let mut lang_seg = div()
        .flex()
        .gap(px(4.0))
        .p(px(3.0))
        .radius(tokens::R_FULL)
        .bg(pal.surface_2)
        .w_full();
    for (lv, label) in [("zh", ail_core::i18n::tr("简体中文")), ("en", "English")] {
        let active = cur_lang == lv;
        let lv_s = lv.to_string();
        let ow = owner.clone();
        lang_seg = lang_seg.child(
            div()
                .id(SharedString::from(format!("set-lang-{lv}")))
                .flex_1()
                .h(px(30.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .on_click(move |_ev, w, cx| {
                    let v = lv_s.clone();
                    ow.update(cx, |r, cx| {
                        r.settings_draft.language = v.clone();
                        r.settings.language = v.clone();
                        ail_core::i18n::set_lang(&v);
                        refresh_settings_inputs_for_lang(r, w, cx);
                        cx.notify();
                    })
                    .ok();
                })
                .child(label),
        );
    }
    let lang_block = uf::field_block(
        pal,
        ail_core::i18n::tr("界面语言"),
        vec![uf::arg_badge(pal, "language")],
        None,
        lang_seg.into_any_element(),
        Some(ail_core::i18n::tr("软件界面、更新日志与提示文案支持简体中文 / English。切换后立即生效，点击底部「保存设置」写入配置；取消会恢复原来的语言。").into()),
    );

    let theme_block = uf::field_block(
        pal,
        ail_core::i18n::tr("明暗模式"),
        vec![uf::arg_badge(pal, "theme")],
        None,
        seg.into_any_element(),
        Some(ail_core::i18n::tr("只切换界面白色 / 黑色底色，不改变布局与强调色。切换会立即预览，点击底部「保存设置」后写入配置文件；取消会恢复原来的外观。").into()),
    );

    // 配色色板
    let seeds = [
        ("violet", ail_core::i18n::tr("紫罗兰"), 0x6750A4u32),
        ("ocean", ail_core::i18n::tr("深海蓝"), 0x2C5D95),
        ("forest", ail_core::i18n::tr("森绿"), 0x2E6B47),
        ("amber", ail_core::i18n::tr("琥珀"), 0x775A00),
        ("rose", ail_core::i18n::tr("玫瑰"), 0x96466A),
        ("slate", ail_core::i18n::tr("石墨"), 0x565B64),
    ];
    let cur_seed = root.settings_draft.seed.clone();
    let seed_label = seeds.iter().find(|s| s.0 == cur_seed).map(|s| s.1).unwrap_or(ail_core::i18n::tr("紫罗兰"));
    let mut sw_row = div().flex().flex_wrap().items_center().gap(px(12.0));
    for (id, _name, hex) in seeds {
        let sel = cur_seed == id;
        let ow = owner.clone();
        let sid = id.to_string();
        let ring = if sel { pal.on_surface } else { tokens::transparent() };
        sw_row = sw_row.child(
            div()
                .id(SharedString::from(format!("set-seed-{id}")))
                .w(px(40.0))
                .h(px(40.0))
                .radius(tokens::R_FULL)
                .bg(tokens::c(hex))
                .border_2()
                .border_color(ring)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .on_click(move |_ev, _w, cx| {
                    let v = sid.clone();
                    ow.update(cx, |r, cx| {
                        r.settings_draft.seed = v.clone();
                        r.settings.seed = v;
                        cx.notify();
                    })
                    .ok();
                })
                .child(if sel { icons::icon("check", 17.0, tokens::c(0xFFFFFF)).into_any_element() } else { div().into_any_element() }),
        );
    }

    let seed_block = div()
        .w_full()
        .mb(px(20.0))
        .child(uf::label_row(
            pal,
            ail_core::i18n::tr("配色"),
            vec![uf::arg_badge(pal, "seed")],
            Some(seed_label.to_string()),
        ))
        .child(div().mt(px(10.0)).child(sw_row))
        .child(uf::desc_text(pal, ail_core::i18n::tr("强调色（配色）会联动窗口按钮、开关、图表以及托盘右键菜单，与上面的明暗底色相互独立。")));

    div()
        .child(lang_block)
        .child(theme_block)
        .child(seed_block)
        .child(uf::switch_card(
            pal,
            "set-sw-animations",
            ail_core::i18n::tr("减少动画"),
            vec![uf::arg_badge(pal, "settings.reduceAnimations")],
            ail_core::i18n::tr("开启后页面切换、弹窗、抽屉与提示不播放过渡动画，立即呈现；关闭（默认）时启用平滑过渡动画。"),
            root.settings_draft.reduce_animations,
            toggle_draft(owner, "reduce_animations"),
        ))
        .into_any_element()
}

pub fn set_traffic_theme_draft(root: &mut Root, theme: &str, cx: &mut Context<Root>) {
    root.settings_draft.traffic_theme = match theme {
        "huorong" => "huorong",
        "custom" => "custom",
        _ => "default",
    }
    .to_string();
    cx.notify();
}

fn hex_c(s: &str) -> Option<arc_gpui::gpui_kit::Hsla> {
    let t = s.trim().trim_start_matches('#');
    if t.len() == 6 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        u32::from_str_radix(t, 16).ok().map(tokens::c)
    } else {
        None
    }
}

fn apply_tf_preset(r: &mut Root, preset: &str, window: &mut Window, cx: &mut Context<Root>) {
    let (bg, text, up, down, opacity) = match preset {
        "light" => ("#FFFFFF", "#323844", "#C97A08", "#3C9E16", 96),
        "huorong" => ("#18191B", "#DDE1EA", "#EEC16B", "#8AD86B", 80),
        "forest" => ("#0F2A22", "#D6F5E6", "#F5C56B", "#4CE3A4", 88),
        "ocean" => ("#10263E", "#D8ECFF", "#6FC3FF", "#5CF2C2", 86),
        _ => ("#17181D", "#DDE1EA", "#FFB84D", "#5CE38D", 94), // dark
    };
    let c = &mut r.settings_draft.traffic_custom;
    c.bg = bg.into();
    c.text = text.into();
    c.up = up.into();
    c.down = down.into();
    c.opacity = opacity;
    if preset == "huorong" {
        c.radius = 2.0;
        c.layout = "minimal".into();
    }
    uf::set_input(r, SET_TF_BG, bg, window, cx);
    uf::set_input(r, SET_TF_TEXT, text, window, cx);
    uf::set_input(r, SET_TF_UP, up, window, cx);
    uf::set_input(r, SET_TF_DOWN, down, window, cx);
    cx.notify();
}

pub fn apply_test_custom_draft(root: &mut Root, cx: &mut Context<Root>) {
    root.settings_draft.traffic_theme = "custom".into();
    root.settings_draft.traffic_custom = ail_core::models::TrafficCustom {
        layout: "card".into(),
        bg: "#103A5C".into(),
        opacity: 85,
        text: "#EAF6FF".into(),
        up: "#FFB020".into(),
        down: "#35E08A".into(),
        font_size: 13.0,
        radius: 14.0,
        width: 180.0,
        height: 76.0,
        show_bars: true,
    };
    // 触发下一次 render 时 populate_settings_inputs 把草稿颜色同步进 4 个输入框
    root.settings_inputs_loaded = false;
    cx.notify();
}

fn tfc_stepper(
    pal: &Palette,
    id_base: &str,
    label: &str,
    val_text: String,
    on_minus: impl Fn(&mut Root) + 'static,
    on_plus: impl Fn(&mut Root) + 'static,
    owner: &WeakEntity<Root>,
) -> AnyElement {
    let om1 = on_minus;
    let om2 = on_plus;
    let o1 = owner.clone();
    let o2 = owner.clone();
    div()
        .w_full()
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_between()
        .child(div().text_size(px(12.5)).text_color(pal.on_surface).child(label.to_string()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(widgets::btn_id(pal, format!("{id_base}-minus"), BtnKind::Outlined, None, "−", true, true, move |_e, _w, cx| {
                    o1.update(cx, |r, rcx| {
                        om1(r);
                        rcx.notify();
                    }).ok();
                }))
                .child(
                    div()
                        .w(px(82.0))
                        .text_center()
                        .font_family(tokens::MONO)
                        .text_size(px(12.5))
                        .text_color(pal.p)
                        .child(val_text),
                )
                .child(widgets::btn_id(pal, format!("{id_base}-plus"), BtnKind::Outlined, None, "+", true, true, move |_e, _w, cx| {
                    o2.update(cx, |r, rcx| {
                        om2(r);
                        rcx.notify();
                    }).ok();
                })),
        )
        .into_any_element()
}
fn tfc_color_card(
    pal: &Palette,
    label: &str,
    key: &str,
    draft_hex: &str,
    root: &mut Root,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let ent = uf::input_ent(root, key, window, cx, draft_hex, "#RRGGBB", false);
    let chip_col = hex_c(draft_hex).unwrap_or(pal.surface_3);
    div()
        .p(px(10.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(18.0)).h(px(18.0)).radius(tokens::R_XS).bg(chip_col).border_1().border_color(pal.outline))
                .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(label.to_string())),
        )
        .child(div().mt(px(8.0)).child(uf::render_input(pal, &ent, true, 32.0, true)))
        .into_any_element()
}

fn tfc_global_opacity_card(root: &Root, pal: &Palette, owner: &WeakEntity<Root>) -> AnyElement {
    let c = root.settings_draft.traffic_custom.sanitized();
    div()
        .w_full()
        .flex_none()
        .p(px(14.0))
        .mb(px(12.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(tfc_stepper(pal, "set-tfc-opacity", ail_core::i18n::tr("背景不透明度（三种主题通用）"), format!("{}%", c.opacity),
            |r| { let v = r.settings_draft.traffic_custom.opacity.clamp(30, 100); r.settings_draft.traffic_custom.opacity = v.saturating_sub(5).max(30); },
            |r| { let v = r.settings_draft.traffic_custom.opacity.clamp(30, 100); r.settings_draft.traffic_custom.opacity = (v + 5).min(100); }, owner))
        .into_any_element()
}

/// 三种悬浮窗主题共用的实时预览区：直接调用 float_net 的三主题共用渲染函数。
fn tfc_preview_block(root: &Root, pal: &Palette, window: &Window) -> AnyElement {
    let c = root.settings_draft.traffic_custom.sanitized();
    let theme_label = match root.settings_draft.traffic_theme.as_str() {
        "huorong" => ail_core::i18n::tr("火绒主题（经典金绿 · DPI 自适应）"),
        "custom" => ail_core::i18n::tr("自定义主题"),
        _ => ail_core::i18n::tr("默认主题"),
    };
    // 与参考图一致的演示速率：118 KB/s 上行、2.9 MB/s 下行
    let demo_up = 118.0 * 1024.0;
    let demo_down = 2.9 * 1024.0 * 1024.0;
    let demo_hist = [12.0, 28.0, 22.0, 40.0, 33.0, 55.0, 44.0, 62.0, 48.0, 70.0, 58.0, 66.0, 50.0, 72.0, 61.0, 68.0];
    let scale = window.scale_factor() as f32;
    let widget: AnyElement = match root.settings_draft.traffic_theme.as_str() {
        "huorong" => crate::float_net::huorong_card(demo_up, demo_down, pal.dark, c.opacity, scale),
        "custom" => crate::float_net::custom_card(&c, demo_up, demo_down, &demo_hist, pal),
        _ => crate::float_net::default_card(demo_up, demo_down, &demo_hist, pal, c.opacity),
    };

    // 预览舞台：均匀棋盘格明暗桌面背景（避免单条硬边界竖缝穿过大卡片文字），让透明度与圆角一目了然
    let mut stage_bg = div().absolute().inset(px(0.0)).rounded(px(9.0)).overflow_hidden().flex().flex_col();
    let cols_n = 24usize;
    for r in 0..5usize {
        let mut row_d = div().flex_1().w_full().flex().flex_row();
        for c in 0..cols_n {
            let light_tile = (r + c) % 2 == 0;
            let hexv: u32 = if light_tile { 0xD6DCEB } else { 0x5B6B8C };
            row_d = row_d.child(div().flex_1().h_full().bg(tokens::c(hexv)));
        }
        stage_bg = stage_bg.child(row_d);
    }

    div()
        .w_full()
        .flex_none()
        .p(px(14.0))
        .mb(px(12.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .w_full()
                .mb(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(ail_core::i18n::tr("悬浮窗实时预览")))
                        .child(uf::badge(pal, theme_label, false, pal.p)),
                )
                .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("与桌面实际悬浮窗同一渲染 · 修改参数/透明度即时刷新"))),
        )
        .child(
            div()
                .w_full()
                .h(px(124.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(pal.outline_var)
                .overflow_hidden()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .child(stage_bg)
                .child(div().flex_none().relative().child(widget)),
        )
        .into_any_element()
}

fn tfc_custom_editor(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let c = root.settings_draft.traffic_custom.sanitized();

    // 布局分段：极简双行 / 图标标签卡片
    let mut layout_seg = div().flex().gap(px(4.0)).p(px(3.0)).radius(tokens::R_FULL).bg(pal.surface_2).w(px(280.0));
    for (lv, label) in [("minimal", ail_core::i18n::tr("极简双行")), ("card", ail_core::i18n::tr("标签卡片"))] {
        let active = c.layout == lv;
        let lv_s = lv.to_string();
        let ow = owner.clone();
        layout_seg = layout_seg.child(
            div()
                .id(SharedString::from(format!("set-tfc-layout-{lv}")))
                .flex_1()
                .h(px(28.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.0))
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .on_click(move |_ev, _w, cx| {
                    let v = lv_s.clone();
                    ow.update(cx, |r, rcx| {
                        r.settings_draft.traffic_custom.layout = v;
                        rcx.notify();
                    }).ok();
                })
                .child(label),
        );
    }

    // 预设配色按钮
    let mut presets = div().flex().flex_wrap().gap(px(8.0));
    for (pv, label, pbg, pup, pdn) in [
        ("dark", ail_core::i18n::tr("暗夜"), 0x17181D, 0xFFB84D, 0x5CE38D),
        ("light", ail_core::i18n::tr("浅色"), 0xFFFFFF, 0xC97A08, 0x3C9E16),
        ("huorong", ail_core::i18n::tr("火绒金绿"), 0x1B1B1B, 0xE5A428, 0x82DC28),
        ("forest", ail_core::i18n::tr("森绿"), 0x0F2A22, 0xF5C56B, 0x4CE3A4),
        ("ocean", ail_core::i18n::tr("深海蓝"), 0x10263E, 0x6FC3FF, 0x5CF2C2),
    ] {
        let ow = owner.clone();
        let pvid = format!("set-tfc-preset-{pv}");
        presets = presets.child(
            div()
                .id(SharedString::from(pvid))
                .h(px(30.0))
                .px(px(11.0))
                .radius(tokens::R_FULL)
                .border_1()
                .border_color(pal.outline)
                .bg(pal.surface)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded_full()
                        .bg(tokens::c(pbg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(tokens::c(pup))),
                )
                .child(div().text_size(px(11.5)).text_color(pal.on_surface).child(label))
                .child(div().w(px(4.0)).h(px(14.0)).rounded(px(2.0)).bg(tokens::c(pdn)))
                .on_click(move |_ev, w, cx| {
                    ow.update(cx, |r, rcx| {
                        apply_tf_preset(r, pv, w, rcx);
                    }).ok();
                }),
        );
    }

    // 实时预览小窗（用草稿参数）
    let pv_bg = hex_c(&c.bg).unwrap_or(tokens::c(0x1E2026));
    let pv_up = hex_c(&c.up).unwrap_or(tokens::c(0xF2A93B));
    let pv_dn = hex_c(&c.down).unwrap_or(tokens::c(0x56D99A));
    let pv_tx = hex_c(&c.text).unwrap_or(tokens::c(0xD7DAE2));
    let pv_fs = c.font_size as f32;
    let preview_inner: AnyElement = if c.layout == "card" {
        div()
            .w(px(c.width as f32))
            .h(px(c.height as f32))
            .rounded(px(c.radius as f32))
            .bg(tokens::alpha(pv_bg, c.opacity as f32 / 100.0))
            .border_1()
            .border_color(tokens::alpha(pv_tx, 0.16))
            .px(px((c.radius as f32 * 0.65).clamp(8.0, 20.0)))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px((pv_fs - 2.0).max(9.0))).text_color(pv_tx).child(ail_core::i18n::tr("↑ 上行")))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(pv_fs)).text_color(pv_up).child("2.3 KB/s")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px((pv_fs - 2.0).max(9.0))).text_color(pv_tx).child(ail_core::i18n::tr("↓ 下行")))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(pv_fs)).text_color(pv_dn).child("0.8 MB/s")),
            )
            .into_any_element()
    } else {
        div()
            .w(px(c.width as f32))
            .h(px(c.height as f32))
            .rounded(px(c.radius as f32))
            .bg(tokens::alpha(pv_bg, c.opacity as f32 / 100.0))
            .border_1()
            .border_color(tokens::alpha(pv_tx, 0.14))
            .pl(px((c.radius as f32 * 0.65).clamp(8.0, 20.0)))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px((pv_fs * 0.45).max(3.0)))
            .child(div().font_family("Segoe UI").text_size(px(pv_fs)).text_color(pv_up).child("↑ 2.3 KB/s"))
            .child(div().font_family("Segoe UI").text_size(px(pv_fs)).text_color(pv_dn).child("↓ 0.8 MB/s"))
            .into_any_element()
    };



    let color_grid = div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(10.0))
        .child(div().w(px(238.0)).child(tfc_color_card(pal, ail_core::i18n::tr("背景色"), SET_TF_BG, &c.bg, root, window, cx)))
        .child(div().w(px(238.0)).child(tfc_color_card(pal, ail_core::i18n::tr("文字/标签色"), SET_TF_TEXT, &c.text, root, window, cx)))
        .child(div().w(px(238.0)).child(tfc_color_card(pal, ail_core::i18n::tr("上行色"), SET_TF_UP, &c.up, root, window, cx)))
        .child(div().w(px(238.0)).child(tfc_color_card(pal, ail_core::i18n::tr("下行色"), SET_TF_DOWN, &c.down, root, window, cx)));

    let mut sliders_col = div().flex().flex_col().gap(px(2.0));
    sliders_col = sliders_col.child(tfc_stepper(pal, "set-tfc-fontsize", ail_core::i18n::tr("字号 (px)"), format!("{:.1}", c.font_size),
        |r| { r.settings_draft.traffic_custom.font_size = (r.settings_draft.traffic_custom.font_size - 0.5).max(10.0); },
        |r| { r.settings_draft.traffic_custom.font_size = (r.settings_draft.traffic_custom.font_size + 0.5).min(22.0); }, owner));
    sliders_col = sliders_col.child(tfc_stepper(pal, "set-tfc-radius", ail_core::i18n::tr("圆角半径 (px)"), format!("{}", c.radius as i32),
        |r| { r.settings_draft.traffic_custom.radius = (r.settings_draft.traffic_custom.radius - 1.0).max(0.0); },
        |r| { r.settings_draft.traffic_custom.radius = (r.settings_draft.traffic_custom.radius + 1.0).min(24.0); }, owner));
    sliders_col = sliders_col.child(tfc_stepper(pal, "set-tfc-width", ail_core::i18n::tr("窗口宽度 (px)"), format!("{}", c.width as i32),
        |r| { r.settings_draft.traffic_custom.width = (r.settings_draft.traffic_custom.width - 8.0).max(96.0); },
        |r| { r.settings_draft.traffic_custom.width = (r.settings_draft.traffic_custom.width + 8.0).min(320.0); }, owner));
    sliders_col = sliders_col.child(tfc_stepper(pal, "set-tfc-height", ail_core::i18n::tr("窗口高度 (px)"), format!("{}", c.height as i32),
        |r| { r.settings_draft.traffic_custom.height = (r.settings_draft.traffic_custom.height - 4.0).max(42.0); },
        |r| { r.settings_draft.traffic_custom.height = (r.settings_draft.traffic_custom.height + 4.0).min(180.0); }, owner));

    // 「预览当前输入颜色」按钮：不点保存也可把键入的 hex 应用到预览草稿
    let preview_input_btn = widgets::btn_id(pal, "set-tfc-preview-inputs", BtnKind::Tonal, Some("eye"), ail_core::i18n::tr("把上方颜色输入应用到预览"), true, true, {
        let ow = owner.clone();
        move |_ev, _w, cx| {
            ow.update(cx, |r, rcx| {
                let bg = uf::val_of(r, rcx, SET_TF_BG);
                let tx = uf::val_of(r, rcx, SET_TF_TEXT);
                let up = uf::val_of(r, rcx, SET_TF_UP);
                let dn = uf::val_of(r, rcx, SET_TF_DOWN);
                let mut tc = r.settings_draft.traffic_custom.clone();
                tc.bg = bg;
                tc.text = tx;
                tc.up = up;
                tc.down = dn;
                r.settings_draft.traffic_custom = tc.sanitized();
                rcx.notify();
            }).ok();
        }
    });

    div()
        .id("set-tfc-editor")
        .w_full()
        .mb(px(14.0))
        .p(px(14.0))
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
                .justify_between()
                .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(ail_core::i18n::tr("自定义悬浮窗样式")))
                .child(layout_seg),
        )
        .child(div().mt(px(12.0)).text_size(px(11.5)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("快捷配色预设")))
        .child(div().mt(px(6.0)).child(presets))
        .child(div().mt(px(10.0)).w_full().flex().justify_between().child(preview_input_btn))

        .child(div().mt(px(10.0)).text_size(px(11.5)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("颜色（#RRGGBB，保存后悬浮窗生效）")))
        .child(div().mt(px(6.0)).child(color_grid))
        .child(div().mt(px(4.0)).text_size(px(11.5)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("几何与排版参数")))
        .child(sliders_col)
        .child(
            div()
                .mt(px(8.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .id("set-tfc-showbars")
                        .h(px(28.0))
                        .px(px(12.0))
                        .radius(tokens::R_FULL)
                        .border_1()
                        .border_color(if c.show_bars { pal.p } else { pal.outline })
                        .bg(if c.show_bars { tokens::alpha(pal.p, 0.12) } else { pal.surface_1 })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(if c.show_bars { pal.p } else { pal.on_surface_var })
                        .child(if c.show_bars { ail_core::i18n::tr("底部微柱图：开启（标签卡片）") } else { ail_core::i18n::tr("底部微柱图：关闭（标签卡片）") })
                        .on_click({
                            let ow = owner.clone();
                            move |_e, _w, cx| {
                                ow.update(cx, |r, rcx| {
                                    r.settings_draft.traffic_custom.show_bars = !r.settings_draft.traffic_custom.show_bars;
                                    rcx.notify();
                                }).ok();
                            }
                        }),
                )
                .child(div().text_size(px(11.0)).text_color(pal.on_surface_var).child(ail_core::i18n::tr("点击「保存设置」后应用到桌面悬浮窗"))),
        )
        .into_any_element()
}

fn tab_window(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let edge_ent = uf::input_ent(root, SET_EDGE, window, cx, "", "", false);
    let cur_tf_theme = match root.settings_draft.traffic_theme.as_str() {
        "huorong" => "huorong",
        "custom" => "custom",
        _ => "default",
    };
    let mut tf_seg = div()
        .flex()
        .gap(px(4.0))
        .p(px(3.0))
        .radius(tokens::R_FULL)
        .bg(pal.surface_2)
        .w_full();
    for (tv, label) in [
        ("default", ail_core::i18n::tr("默认主题（圆角卡片 + 曲线）")),
        ("huorong", ail_core::i18n::tr("火绒主题（经典金绿 · 自适应缩放）")),
        ("custom", ail_core::i18n::tr("自定义主题")),
    ] {
        let active = cur_tf_theme == tv;
        let tv_s = tv.to_string();
        let ow = owner.clone();
        tf_seg = tf_seg.child(
            div()
                .id(SharedString::from(format!("set-tfloat-{tv}")))
                .flex_1()
                .h(px(30.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.0))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .on_click(move |_ev, _w, cx| {
                    let v = tv_s.clone();
                    ow.update(cx, |r, cx| {
                        set_traffic_theme_draft(r, &v, cx);
                    })
                    .ok();
                })
                .child(label),
        );
    }

    let tf_theme_block = uf::field_block(
        pal,
        ail_core::i18n::tr("悬浮窗主题"),
        vec![uf::arg_badge(pal, "trafficTheme")],
        None,
        tf_seg.into_any_element(),
        Some(ail_core::i18n::tr("这里的「主题」指悬浮窗的整体布局与样式风格（区别于外观页的「明暗模式」底色和「配色」强调色）。火绒主题自动跟随明暗模式并随系统 DPI 缩放，鼠标悬停还会弹出实时上传/下载小窗。自定义主题支持颜色、透明度、字号、圆角与宽高。点击「保存设置」后生效。").into()),
    );

    let mut win_div = div()
        .child(uf::switch_card(
            pal,
            "set-sw-mintray",
            ail_core::i18n::tr("关闭窗口时最小化到托盘"),
            vec![uf::arg_badge(pal, "minimizeToTray")],
            ail_core::i18n::tr("开启：点右上角 × 只把窗口收进托盘，服务继续运行。关闭：点 × 直接退出启动器；若还有服务在运行，会按下面的确认选项处理。"),
            root.settings_draft.minimize_to_tray,
            toggle_draft(owner, "minimizeToTray"),
        ))
        .child(uf::switch_card(
            pal,
            "set-sw-trafficfloat",
            ail_core::i18n::tr("流量悬浮窗"),
            vec![uf::arg_badge(pal, "trafficOverlay")],
            ail_core::i18n::tr("开启（默认）：在桌面显示置顶小窗实时刷新上下行速率。按住悬浮窗任意位置可拖动（自动记忆位置），双击可唤起并置前主窗口；悬浮窗右键无任何菜单（更干净），关闭请取消本开关并保存，或右键托盘图标在菜单里切换「流量悬浮窗」。"),
            root.settings_draft.traffic_overlay,
            toggle_draft(owner, "trafficOverlay"),
        ))
        .child(tf_theme_block)
        .child(tfc_preview_block(root, pal, window))
        .child(tfc_global_opacity_card(root, pal, owner));
    if cur_tf_theme == "custom" {
        win_div = win_div.child(tfc_custom_editor(root, pal, owner, window, cx));
    }

    win_div
        .child(uf::switch_card(
            pal,
            "set-sw-confirmquit",
            ail_core::i18n::tr("退出时确认"),
            vec![uf::arg_badge(pal, "confirmQuit")],
            ail_core::i18n::tr("仅在「关闭即退出」模式下生效：退出前若有服务在运行，先询问一次。"),
            root.settings_draft.confirm_quit,
            toggle_draft(owner, "confirmQuit"),
        ))
        .child(uf::field_block(
            pal,
            ail_core::i18n::tr("默认浏览器"),
            vec![uf::arg_badge(pal, "edgePath")],
            None,
            uf::render_input(pal, &edge_ent, true, 36.0, true),
            Some(ail_core::i18n::tr("打开服务网页时使用的 Edge 可执行文件路径，以应用窗口模式打开。留空会按系统位置自动查找。").into()),
        ))
        .into_any_element()
}

fn tab_network(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let cur_mode = root.settings_draft.proxy_mode.clone();
    let mut seg = div().flex().gap(px(4.0)).p(px(3.0)).radius(tokens::R_FULL).bg(pal.surface_2).w_full();
    for (pv, label) in [("system", ail_core::i18n::tr("跟随系统")), ("direct", ail_core::i18n::tr("直连")), ("custom", ail_core::i18n::tr("自定义"))] {
        let active = cur_mode == pv;
        let pv_s = pv.to_string();
        let ow = owner.clone();
        seg = seg.child(
            div()
                .id(SharedString::from(format!("set-proxy-{pv}")))
                .flex_1()
                .h(px(30.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .on_click(move |_ev, _w, cx| {
                    let v = pv_s.clone();
                    ow.update(cx, |r, cx| {
                        r.settings_draft.proxy_mode = v;
                        cx.notify();
                    })
                    .ok();
                })
                .child(label),
        );
    }

    let proxy_url_ent = uf::input_ent(root, SET_PROXY_URL, window, cx, "", "http://127.0.0.1:7890", false);
    let proxy_control = div()
        .child(seg)
        .child(div().mt(px(8.0)).child(uf::render_input(pal, &proxy_url_ent, true, 36.0, cur_mode == "custom")));

    // Token 测试
    let gh_ent = uf::input_ent(root, SET_GH_TOKEN, window, cx, "", "", true);
    let tok = &root.token_test;
    let tok_col = match tok.0.as_str() {
        "ok" => pal.ok,
        "err" => pal.err,
        "busy" => pal.p,
        _ => pal.on_surface_dim,
    };
    let gh_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(uf::render_password(pal, &gh_ent, 36.0, cx)),
        )
        .child(widgets::btn_id(
            pal,
            "set-token-test",
            BtnKind::Outlined,
            Some("shield"),
            if tok.0 == "busy" { ail_core::i18n::tr("验证中…") } else { ail_core::i18n::tr("测试 Token") },
            true,
            tok.0 != "busy",
            {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, cx| r.test_github_token(cx)).ok();
                }
            },
        ));
    let mut token_status = div()
        .mt(px(6.0))
        .flex()
        .flex_col()
        .gap(px(2.0));
    let lines_src = if tok.1.is_empty() {
        ail_core::i18n::tr("保存或点击「测试 Token」后显示有效性").to_string()
    } else {
        tok.1.clone()
    };
    for line in lines_src.lines() {
        token_status = token_status.child(
            div()
                .text_size(px(11.5))
                .text_color(tok_col)
                .child(line.to_string()),
        );
    }
    let token_block = div()
        .w_full()
        .mb(px(18.0))
        .child(uf::label_row(pal, "GitHub Token", vec![uf::arg_badge(pal, "githubToken · Authorization: Bearer")], None))
        .child(div().mt(px(7.0)).child(gh_row))
        .child(token_status)
        .child(uf::desc_text(pal, ail_core::i18n::tr("用于检查更新、下载 Release、在线查询仓库文档；只发往 api.github.com。未填写时匿名限额 60 次/小时，填写后为 5000 次/小时（搜索 30 次/分钟、GraphQL 5000 次/小时）。")));

    // GitHub 镜像站配置与测试
    let mirror_path = root.paths.github_mirrors_file().to_string_lossy().to_string();
    let mirror_count = root.settings_draft.github_mirrors.mirrors.iter().filter(|m| m.enabled).count();
    let mt = &root.mirror_test;
    let mt_col = match mt.0.as_str() {
        "ok" => pal.ok,
        "err" => pal.err,
        "busy" => pal.p,
        _ => pal.on_surface_dim,
    };
    let mirror_status_src = if mt.1.is_empty() {
        ail_core::i18n::tr("镜像站列表来自 config/github-mirrors.json；可追加镜像条目后点「重新加载配置」再测试。").to_string()
    } else {
        mt.1.clone()
    };
    let mut mirror_status = div().mt(px(6.0)).flex().flex_col().gap(px(2.0));
    for line in mirror_status_src.lines() {
        mirror_status = mirror_status.child(div().text_size(px(11.5)).text_color(mt_col).child(line.to_string()));
    }
    let mirror_block = div()
        .w_full()
        .mb(px(18.0))
        .child(uf::switch_card(
            pal,
            "set-sw-ghmirror",
            ail_core::i18n::tr("启用 GitHub 镜像站"),
            vec![uf::arg_badge(pal, "githubMirrorEnabled")],
            ail_core::i18n::tr("默认关闭。开启后检查更新、下载 Release、读取模板/图标、查询仓库资料以及 git clone 都会按配置顺序优先尝试镜像站，失败自动回退下一个镜像与直连；走镜像时不会发送 GitHub Token。"),
            root.settings_draft.github_mirror_enabled,
            toggle_draft(owner, "githubMirrorEnabled"),
        ))
        .child(
            div()
                .mt(px(10.0))
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.0))
                .child(widgets::pill(
                    pal,
                    &ail_core::tf!("已启用 {} 个镜像站", mirror_count),
                    pal.p,
                    pal.p_c,
                    11.0,
                ))
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(11.0))
                        .text_color(pal.on_surface_dim)
                        .child(mirror_path.clone()),
                ),
        )
        .child(
            div()
                .mt(px(8.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(widgets::btn_id(pal, "set-mirror-open", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("打开镜像配置"), true, true, {
                    let dir = mirror_path.clone();
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.reveal(&dir, rcx)).ok();
                    }
                }))
                .child(widgets::btn_id(pal, "set-mirror-reload", BtnKind::Outlined, Some("refresh"), ail_core::i18n::tr("重新加载配置"), true, true, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.reload_mirror_config(rcx)).ok();
                    }
                }))
                .child(widgets::btn_id(pal, "set-mirror-test", BtnKind::Tonal, Some("network"), if mt.0 == "busy" { ail_core::i18n::tr("测试中…") } else { ail_core::i18n::tr("测试镜像") }, true, mt.0 != "busy", {
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.test_github_mirrors(rcx)).ok();
                    }
                })),
        )
        .child(mirror_status)
        .child(uf::desc_text(pal, ail_core::i18n::tr("配置文件格式：{\"mirrors\":[{\"name\":\"节点名\",\"prefix\":\"https://gh-proxy.org/\",\"enabled\":true}]}。prefix 直接拼在完整 GitHub 原始链接前；查询参数型镜像可写 {url} 占位符。")));

    div()
        .child(uf::field_block(
            pal,
            ail_core::i18n::tr("启动器网络代理"),
            vec![uf::arg_badge(pal, "proxyMode / proxyUrl")],
            None,
            proxy_control.into_any_element(),
            Some(ail_core::i18n::tr("只影响启动器自身的联网：检查更新、下载新版本、读取版本信息。各个服务自己的网络不走这里，也不会被改动。「跟随系统」使用 Windows 系统代理；「直连」不使用任何代理；「自定义」填 HTTP 代理地址。").into()),
        ))
        .child(token_block)
        .child(mirror_block)
        .child(uf::switch_card(
            pal,
            "set-sw-autostart",
            ail_core::i18n::tr("开机启动"),
            vec![uf::arg_badge(pal, "autoStart")],
            ail_core::i18n::tr("登录 Windows 后自动启动 AILancher 并收进系统托盘运行。只在点击「保存设置」时写入/移除系统自启项。"),
            root.settings_draft.auto_start,
            toggle_draft(owner, "autoStart"),
        ))
        .into_any_element()
}

fn tab_ai(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    // Basalt 一键填入卡片
    let mut basalt_card = div()
        .w_full()
        .mb(px(20.0))
        .p(px(15.0))
        .radius(tokens::R_M)
        .bg(pal.p_c)
        .border_1()
        .border_color(tokens::mix(pal.p, pal.surface, 55.0))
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
                        .child(icons::icon("cube", 17.0, pal.p))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.on_surface)
                                .child(ail_core::i18n::tr("本地模型服务（Basalt / Ollama）")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(widgets::btn_id(
                            pal,
                            "set-basalt-fill",
                            BtnKind::Tonal,
                            Some("download"),
                            if root.basalt_busy { ail_core::i18n::tr("正在读取本地模型服务…") } else { ail_core::i18n::tr("从 Basalt 填入") },
                            true,
                            !root.basalt_busy,
                            {
                                let ow = owner.clone();
                                move |_ev, _w, cx| {
                                    ow.update(cx, |r, cx| r.fill_from_basalt(cx)).ok();
                                }
                            },
                        ))
                        .child(widgets::btn_id(
                            pal,
                            "set-ollama-fill",
                            BtnKind::Filled,
                            Some("download"),
                            if root.basalt_busy { ail_core::i18n::tr("正在读取本地模型服务…") } else { ail_core::i18n::tr("从 Ollama 填入") },
                            true,
                            !root.basalt_busy,
                            {
                                let ow = owner.clone();
                                move |_ev, _w, cx| {
                                    ow.update(cx, |r, cx| r.fill_from_ollama(cx)).ok();
                                }
                            },
                        )),
                ),
        )
        .child(uf::desc_text(
            pal,
            ail_core::i18n::tr("自动读取本机 Basalt（Web 端口、API Key、默认/最近模型）或 Ollama（服务地址与已加载/已安装模型）；Ollama 会填入 OpenAI 兼容地址 /v1 与占位密钥 ollama。填入后可点「自动获取」核对模型列表。"),
        ));
    if let Some((ok, msg)) = &root.basalt_msg {
        basalt_card = basalt_card.child(
            div()
                .mt(px(6.0))
                .text_size(px(11.5))
                .text_color(if *ok { pal.ok } else { pal.err })
                .child(msg.clone()),
        );
    }

    let base_ent = uf::input_ent(root, SET_AI_BASE, window, cx, "", "", false);
    let key_ent = uf::input_ent(root, SET_AI_KEY, window, cx, "", "", true);
    let model_ent = uf::input_ent(root, SET_AI_MODEL, window, cx, "", "", false);

    // 模型候选列表
    let mut model_list_el: Option<AnyElement> = None;
    if !root.ai_models.is_empty() {
        let mut wrap = div().mt(px(8.0)).flex().flex_wrap().gap(px(6.0));
        for (i, m) in root.ai_models.iter().take(80).enumerate() {
            let label = if m.state.is_empty() { m.id.clone() } else { format!("{} · {}", m.id, m.state) };
            let mid = m.id.clone();
            let ow = owner.clone();
            let sel = root
                .inputs
                .get(SET_AI_MODEL)
                .map(|e| e.read(cx).value().to_string() == m.id)
                .unwrap_or(false);
            wrap = wrap.child(
                div()
                    .id(SharedString::from(format!("set-model-cand-{i}")))
                    .px(px(10.0))
                    .py(px(5.0))
                    .radius(tokens::R_S)
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .bg(if sel { pal.p } else { pal.surface_2 })
                    .text_color(if sel { pal.on_p } else { pal.on_surface_var })
                    .border_1()
                    .border_color(pal.outline_var)
                    .on_click(move |_ev, w, cx| {
                        let val = mid.clone();
                        ow.update(cx, |r, rcx| {
                            uf::set_input(r, SET_AI_MODEL, &val, w, rcx);
                            rcx.notify();
                        })
                        .ok();
                    })
                    .child(label),
            );
        }
        model_list_el = Some(wrap.into_any_element());
    }

    let m_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, &model_ent, true, 36.0, true)))
        .child(widgets::btn_id(
            pal,
            "set-ai-list-models",
            BtnKind::Outlined,
            Some("refresh"),
            if root.ai_models_busy { ail_core::i18n::tr("获取中…") } else { ail_core::i18n::tr("自动获取") },
            true,
            !root.ai_models_busy,
            {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, cx| r.list_ai_models(cx)).ok();
                }
            },
        ));

    let (mm_lvl, mm_txt) = &root.ai_models_msg;
    let mm_col = match mm_lvl.as_str() {
        "ok" => pal.ok,
        "err" => pal.err,
        _ => pal.on_surface_dim,
    };

    let test_btn = widgets::btn_id(
        pal,
        "set-ai-test",
        BtnKind::Tonal,
        Some("bolt"),
        if root.ai_test_busy { ail_core::i18n::tr("正在测试…") } else { ail_core::i18n::tr("测试连接") },
        false,
        !root.ai_test_busy,
        {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, cx| r.test_ai_connection(cx)).ok();
            }
        },
    );
    let (tm_lvl, tm_txt) = &root.ai_test_msg;
    let tm_col = match tm_lvl.as_str() {
        "ok" => pal.ok,
        "err" => pal.err,
        _ => pal.on_surface_dim,
    };

    let mut ai_fields = div().child(basalt_card);
    ai_fields = ai_fields.child(uf::field_block(
        pal,
        ail_core::i18n::tr("接口地址"),
        vec![uf::arg_badge(pal, "aiBaseUrl")],
        None,
        uf::render_input(pal, &base_ent, true, 36.0, true),
        Some(ail_core::i18n::tr("OpenAI / Anthropic 兼容接口的根地址（以 /v1 结尾）。AI 会请求其下的 /chat/completions。").into()),
    ));
    ai_fields = ai_fields.child(uf::field_block(
        pal,
        ail_core::i18n::tr("密钥"),
        vec![uf::arg_badge(pal, "aiApiKey")],
        None,
        uf::render_password(pal, &key_ent, 36.0, cx),
        Some(ail_core::i18n::tr("留空则请求不带 Authorization 头；云端 API 填对应 Key；检测到 Basalt 时可直接用上方按钮自动填入。密钥明文保存在 data\\settings.json，只在本机使用。").into()),
    ));
    let mut model_block = div()
        .w_full()
        .mb(px(18.0))
        .child(uf::label_row(pal, ail_core::i18n::tr("模型名称"), vec![uf::arg_badge(pal, "aiModel")], None))
        .child(div().mt(px(7.0)).child(m_row));
    if let Some(ml) = model_list_el {
        model_block = model_block.child(ml);
    }
    model_block = model_block
        .child(
            div()
                .mt(px(6.0))
                .text_size(px(11.5))
                .text_color(mm_col)
                .child(mm_txt.clone()),
        )
        .child(
            div()
                .mt(px(10.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(test_btn)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(11.5))
                        .text_color(tm_col)
                        .child(tm_txt.clone()),
                ),
        )
        .child(uf::desc_text(
            pal,
            ail_core::i18n::tr("传给接口的 model 字段，必须是接口模型列表里的 ID。「自动获取」会读取 /models 返回的可用模型（点击胶囊直接选用）；「测试连接」会用当前填写但未保存的配置实际发一次极小对话，验证地址、密钥与模型可用。"),
        ));
    ai_fields = ai_fields.child(model_block);

    // 提示词编辑区
    let prompt_ent = uf::area_ent(root, SET_AI_PROMPT, window, cx, ai::DEFAULT_PROMPT, "");
    let edit_ent = uf::area_ent(root, SET_AI_EDIT, window, cx, ai::DEFAULT_EDIT_PROMPT, "");

    let prompt_head = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .child(uf::label_row(pal, ail_core::i18n::tr("新增服务提示词"), vec![uf::arg_badge(pal, "aiPrompt")], None))
        .child(widgets::btn_id(pal, "set-prompt-reset", BtnKind::Text, Some("refresh"), ail_core::i18n::tr("恢复默认"), true, true, {
            let ow = owner.clone();
            move |_ev, w, cx| {
                ow.update(cx, |r, rcx| {
                    uf::set_area(r, SET_AI_PROMPT, ai::DEFAULT_PROMPT, w, rcx);
                    r.toast(ail_core::i18n::tr("已恢复默认新增提示词（保存后生效）"), ToastLevel::Info, rcx);
                })
                .ok();
            }
        }));
    ai_fields = ai_fields.child(prompt_head).child(uf::render_area(pal, &prompt_ent, 210.0, true));
    ai_fields = ai_fields.child(placeholder_grid(pal, &ai::PLACEHOLDER_DOCS, "create"));

    let edit_head = div()
        .w_full()
        .mt(px(20.0))
        .flex()
        .items_center()
        .justify_between()
        .child(uf::label_row(pal, ail_core::i18n::tr("编辑 / 调参提示词"), vec![uf::arg_badge(pal, "aiEditPrompt")], None))
        .child(widgets::btn_id(pal, "set-edit-prompt-reset", BtnKind::Text, Some("refresh"), ail_core::i18n::tr("恢复默认"), true, true, {
            let ow = owner.clone();
            move |_ev, w, cx| {
                ow.update(cx, |r, rcx| {
                    uf::set_area(r, SET_AI_EDIT, ai::DEFAULT_EDIT_PROMPT, w, rcx);
                    r.toast(ail_core::i18n::tr("已恢复默认编辑 / 调参提示词（保存后生效）"), ToastLevel::Info, rcx);
                })
                .ok();
            }
        }));
    ai_fields = ai_fields.child(edit_head).child(uf::render_area(pal, &edit_ent, 210.0, true));
    ai_fields = ai_fields.child(placeholder_grid(pal, &ai::EDIT_PLACEHOLDER_DOCS, "edit"));
    ai_fields = ai_fields.child(uf::desc_text(
        pal,
        ail_core::i18n::tr("提示词支持 {{占位符}} 注入。保存时空白表示恢复默认模板；编辑与参数抽屉调用「编辑 / 调参提示词」，新增服务调用上方提示词。"),
    ));

    ai_fields.into_any_element()
}

fn placeholder_grid(pal: &Palette, docs: &[(&str, &str)], tag: &str) -> AnyElement {
    let mut grid = div().mt(px(8.0)).mb(px(6.0)).w_full().flex().flex_wrap().gap(px(6.0));
    for (i, (name, desc)) in docs.iter().enumerate() {
        let placeholder = if name.starts_with("{{") { name.to_string() } else { format!("{{{{{name}}}}}") };
        grid = grid.child(
            div()
                .id(SharedString::from(format!("ph-{tag}-{i}")))
                .px(px(8.0))
                .py(px(4.0))
                .radius(tokens::R_S)
                .bg(pal.surface_2)
                .border_1()
                .border_color(pal.outline_var)
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_click({
                    let ph = placeholder.clone();
                    move |_ev, _w, cx| {
                        cx.write_to_clipboard(arc_gpui::gpui_kit::ClipboardItem::new_string(ph.clone()));
                    }
                })
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(10.5))
                        .text_color(pal.p)
                        .child(placeholder.clone()),
                )
                .child(div().text_size(px(10.5)).text_color(pal.on_surface_dim).child(desc.to_string())),
        );
    }
    div().child(uf::desc_text(pal, ail_core::i18n::tr("可用占位符（点击任意占位符复制到剪贴板）："))).child(grid).into_any_element()
}

fn tab_logs(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let max_ent = uf::input_ent(root, SET_SH_MAX, window, cx, "0", "0", false);
    let th_ent = uf::input_ent(root, SET_SH_THRESHOLD, window, cx, "90", "90", false);
    let days_ent = uf::input_ent(root, SET_LOG_DAYS, window, cx, "30", "30", false);
    let max_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(div().flex_1().min_w(px(0.0)).child(uf::render_input(pal, &max_ent, true, 36.0, true)))
        .child(widgets::btn_id(pal, "set-open-history", BtnKind::Outlined, Some("history"), ail_core::i18n::tr("查看采样历史"), true, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, cx| r.open_history(cx)).ok();
            }
        }));

    div()
        .child(uf::switch_card(
            pal,
            "set-sw-sh-enabled",
            ail_core::i18n::tr("记录采样历史"),
            vec![uf::arg_badge(pal, "sampleHistoryEnabled")],
            ail_core::i18n::tr("有服务正在运行或启动中时，每 2 秒检查一次 CPU、内存、显存和 GPU 3D；任意一项达到下方阈值才把这一刻写入采样历史，方便事后回看「刚才是哪个进程/服务吃满了资源」。"),
            root.settings_draft.sample_history_enabled,
            toggle_draft(owner, "sampleHistoryEnabled"),
        ))
        .child(uf::field_block(
            pal,
            ail_core::i18n::tr("记录阈值"),
            vec![uf::arg_badge(pal, "sampleHistoryThreshold")],
            Some("%".into()),
            div().w(px(220.0)).child(uf::render_input(pal, &th_ent, true, 36.0, true)).into_any_element(),
            Some(ail_core::i18n::tr("1–100，默认 90。只有 CPU、内存、显存（已用/总量）、GPU 3D 四项中任意一项达到或超过该百分比时才记录一条采样；都低于阈值时不记录。").into()),
        ))
        .child(uf::field_block(
            pal,
            ail_core::i18n::tr("单日记录上限"),
            vec![uf::arg_badge(pal, "sampleHistoryMax")],
            Some(ail_core::i18n::tr("条 / 天").into()),
            max_row.into_any_element(),
            Some(ail_core::i18n::tr("0 = 不限制（默认）；达到上限后自动丢弃当天最早的记录。历史按天保存在 data\\sample-history\\YYYY-MM-DD.jsonl，重启不丢；关闭上方开关只会停止记录，已有历史保留。").into()),
        ))
        .child(uf::field_block(
            pal,
            ail_core::i18n::tr("日志保留时长"),
            vec![uf::arg_badge(pal, "logRetentionDays")],
            Some(ail_core::i18n::tr("天").into()),
            uf::render_input(pal, &days_ent, true, 36.0, true),
            Some(ail_core::i18n::tr("默认 30 天（1–3650）；启动时与保存设置时自动清理 logs 目录中更早的日志文件。").into()),
        ))
        .into_any_element()
}

fn tab_memory(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> AnyElement {
    let mut ent = uf::area_ent(root, SET_MEM_KEEP, window, cx, "", ail_core::i18n::tr("每行一个进程名，不含 .exe"));
    let cur = uf::area_val(root, cx, SET_MEM_KEEP);
    let names = ail_core::memrel::normalize_keep_names(&[cur]);
    let mut card = div()
        .w_full()
        .mb(px(16.0))
        .p(px(18.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().text_size(px(14.0)).font_weight(FontWeight::BOLD).text_color(pal.on_surface).child(ail_core::i18n::tr("释放内存保留白名单")))
                        .child(uf::arg_badge(pal, "memoryKeepProcesses"))
                        .child(widgets::pill(pal, &ail_core::tf!("{} 项", names.len()), pal.p, pal.p_c, 11.0)),
                )
                .child(widgets::btn_id(pal, "set-mem-reset", BtnKind::Outlined, Some("refresh"), ail_core::i18n::tr("恢复默认白名单"), true, true, {
                    let ow = owner.clone();
                    move |_ev, w, cx| {
                        let txt = ail_core::memrel::default_whitelist().join("\n");
                        ow.update(cx, |r, rcx| {
                            uf::set_area(r, SET_MEM_KEEP, &txt, w, rcx);
                            rcx.notify();
                        }).ok();
                    }
                })),
        )
        .child(uf::desc_text(pal, ail_core::i18n::tr("点击「释放内存」并选择结束非关键进程时：名单里的进程及其子进程会保留；Windows 系统进程、系统目录程序、AILancher 自身与正在运行的服务始终受保护，不受此名单影响。")))
        .child(div().mt(px(10.0)).child(uf::render_area(pal, &ent, 320.0, true)))
        .child(uf::desc_text(pal, ail_core::i18n::tr("每行一个进程名（也可用逗号分隔），大小写不敏感，`.exe` 后缀可省略。默认内置外壳、输入法、安全中心、驱动面板、Doubao、Alma、常见代理等；删除某项后，执行「结束非关键进程」时它可能被关闭，请谨慎调整。保存设置后立即生效。")));
    card.into_any_element()
}

fn tab_files(root: &Root, pal: &Palette, owner: &WeakEntity<Root>) -> AnyElement {
    let p = &root.paths;
    let cards = [
        (ail_core::i18n::tr("服务模板目录（Schema）"), p.schemas_dir().to_string_lossy().to_string(), ail_core::i18n::tr("可复用的服务蓝图：图标、Git 仓库、字段定义与默认值；不直接显示在服务列表。首次启动从 GitHub 拉取，不再随安装包分发。")),
        (ail_core::i18n::tr("服务图标缓存（与模板同目录）"), p.logos_dir().to_string_lossy().to_string(), ail_core::i18n::tr("模板与服务的原图标 PNG 和取色元数据，位于模板目录下的 icons/ 子目录；旧版 data/logos 会自动迁移到这里。")),
        (ail_core::i18n::tr("GitHub 镜像站配置"), p.github_mirrors_file().to_string_lossy().to_string(), ail_core::i18n::tr("镜像站列表 JSON，可追加节点、前缀与启停状态；总开关在「设置 → 网络与启动」。")),
        (ail_core::i18n::tr("服务实例目录"), p.services_dir().to_string_lossy().to_string(), ail_core::i18n::tr("每个用户服务一个 JSON，只存安装路径、可执行文件、配置文件与排序，并引用一个模板。")),
        (ail_core::i18n::tr("我的改动（用户参数）"), p.overrides_file().to_string_lossy().to_string(), ail_core::i18n::tr("每个服务实例的参数值、附加参数、环境变量与图标/主题色覆盖。")),
        (ail_core::i18n::tr("全局设置"), p.settings_file().to_string_lossy().to_string(), ail_core::i18n::tr("外观、窗口行为、代理、GitHub Token、镜像站开关与 AI 接口配置。")),
        (ail_core::i18n::tr("运行日志目录"), p.log_dir().to_string_lossy().to_string(), ail_core::i18n::tr("按服务拆分，受「日志保留时长」自动清理。")),
        (ail_core::i18n::tr("采样历史目录"), p.sample_history_dir().to_string_lossy().to_string(), ail_core::i18n::tr("按天保存的 CPU、内存、显卡采样记录（YYYY-MM-DD.jsonl）。")),
    ];
    let mut col = div();
    for (l, path, d) in cards {
        col = col.child(path_card(pal, l, &path, d));
    }
    col = col.child(
        div()
            .mt(px(8.0))
            .flex()
            .flex_wrap()
            .gap(px(10.0))
            .child(widgets::btn_id(pal, "set-open-data", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("打开数据目录"), true, true, {
                let dir = p.data_dir().to_string_lossy().to_string();
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| r.reveal(&dir, rcx)).ok();
                }
            }))
            .child(widgets::btn_id(pal, "set-open-schemadir", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("服务模板目录"), true, true, {
                let dir = p.schemas_dir().to_string_lossy().to_string();
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| r.reveal(&dir, rcx)).ok();
                }
            }))
            .child(widgets::btn_id(pal, "set-open-svcdir", BtnKind::Outlined, Some("folder"), ail_core::i18n::tr("服务实例目录"), true, true, {
                let dir = p.services_dir().to_string_lossy().to_string();
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| r.reveal(&dir, rcx)).ok();
                }
            }))
            .child(widgets::btn_id(pal, "set-reload-svcs", BtnKind::Tonal, Some("refresh"), ail_core::i18n::tr("刷新配置"), true, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, cx| r.reload_services(cx)).ok();
                }
            }))
            .child(widgets::btn_id(pal, "set-sync-templates", BtnKind::Tonal, Some("cloud"), if root.syncing_templates { ail_core::i18n::tr("正在拉取模板…") } else { ail_core::i18n::tr("刷新模板与图标") }, true, !root.syncing_templates, {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, cx| r.start_template_sync(true, false, cx)).ok();
                }
            })),
    );
    let tsm = &root.template_sync_msg;
    if !tsm.1.is_empty() {
        let col_t = match tsm.0.as_str() { "ok" => pal.ok, "err" => pal.err, _ => pal.p };
        let mut tbox = div().mb(px(8.0)).flex().flex_col().gap(px(2.0));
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
        col = col.child(tbox);
    }
    col.child(uf::desc_text(pal, ail_core::i18n::tr("新增服务先选模板（Schema）再在右侧配置本机路径与参数；模板文件或实例文件变化都会热刷新，不需要重启 AILancher。模板与图标不再随压缩包提供：首次启动自动从 GitHub 拉取，之后可点「刷新模板与图标」更新。"))).into_any_element()
}

fn tab_about(root: &Root, pal: &Palette, owner: &WeakEntity<Root>) -> AnyElement {
    div()
        .child(
            div()
                .w_full()
                .mb(px(16.0))
                .p(px(18.0))
                .radius(tokens::R_M)
                .bg(pal.surface_1)
                .border_1()
                .border_color(pal.outline_var)
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .w(px(44.0))
                        .h(px(44.0))
                        .radius(tokens::R_M)
                        .bg(pal.p)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icons::brand_mark(26.0, pal.on_p)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().text_size(px(18.0)).font_weight(FontWeight::BOLD).child("AILancher"))
                                .child(widgets::pill(pal, &format!("v{VERSION}"), pal.p, pal.p_c, 11.0)),
                        )
                        .child(uf::desc_text(pal, ail_core::i18n::tr("本地服务图形化启动器 · 资源监控 · 版本管理（Rust + GPUI 原生版）"))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(widgets::btn_id(pal, "set-about-upd", BtnKind::Tonal, Some("refresh"), ail_core::i18n::tr("检查更新"), true, true, {
                            let ow = owner.clone();
                            move |_ev, _w, cx| {
                                ow.update(cx, |r, cx| r.open_self_update_check(cx)).ok();
                            }
                        }))
                        .child(widgets::btn_id(pal, "set-about-notes", BtnKind::Outlined, Some("history"), ail_core::i18n::tr("更新日志"), true, true, {
                            let ow = owner.clone();
                            move |_ev, _w, cx| {
                                ow.update(cx, |r, cx| {
                                    r.modal = Some(Modal::Notes);
                                    cx.notify();
                                })
                                .ok();
                            }
                        })),
                ),
        )
        .child(path_card(pal, ail_core::i18n::tr("当前版本"), &format!("v{VERSION}"), ail_core::i18n::tr("Rust（GPUI）原生正式版；自 v1.6.0 起独立演进，C# 版仅保留纯源码存档不再运行。")))
        .child(path_card(pal, ail_core::i18n::tr("运行模式"), ail_core::i18n::tr("Windows · Rust + GPUI（原生 D3D 渲染）"), ail_core::i18n::tr("无 WebView2 运行时开销；配置目录、服务 JSON 与覆盖文件与 C# 版格式一致。")))
        .child(path_card(pal, ail_core::i18n::tr("服务数量"), &ail_core::tf!("{} 个服务定义", root.defs.len()), &ail_core::tf!("运行中的服务：{} 个", root.statuses.iter().filter(|s| matches!(s.state, ail_core::runner::SvcState::Running)).count())))
        .child(uf::switch_card(
            pal,
            "set-sw-autoselfupdate",
            ail_core::i18n::tr("启动时自动检查 AILancher 更新"),
            vec![uf::arg_badge(pal, "autoCheckSelfUpdate")],
            ail_core::i18n::tr("每次打开主界面时在后台查询 GitHub 上的最新正式版，发现新版本会弹窗提示并支持一键更新；关闭后仍可在本页点击「检查更新」手动检查。"),
            root.settings_draft.auto_check_self_update,
            toggle_draft(owner, "autoCheckSelfUpdate"),
        ))
        .into_any_element()
}

pub fn commit_and_close(root: &mut Root, _window: &mut Window, cx: &mut Context<Root>) {
    commit_settings(root, cx);
}

pub fn commit_settings(root: &mut Root, cx: &mut Context<Root>) {
    let mut s = root.settings_draft.clone();
    let non_empty = |v: String| {
        let t = v.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    };
    s.edge_path = non_empty(uf::val_of(root, cx, SET_EDGE));
    s.proxy_url = non_empty(uf::val_of(root, cx, SET_PROXY_URL));
    s.github_token = non_empty(uf::val_of(root, cx, SET_GH_TOKEN));
    s.ai_base_url = non_empty(uf::val_of(root, cx, SET_AI_BASE));
    s.ai_api_key = non_empty(uf::val_of(root, cx, SET_AI_KEY));
    s.ai_model = non_empty(uf::val_of(root, cx, SET_AI_MODEL));
    let sh_max: i32 = uf::val_of(root, cx, SET_SH_MAX).trim().parse().unwrap_or(0);
    s.sample_history_max = sh_max.max(0);
    let sh_th: f64 = uf::val_of(root, cx, SET_SH_THRESHOLD).trim().parse().unwrap_or(90.0);
    s.sample_history_threshold = if sh_th.is_finite() { sh_th.clamp(1.0, 100.0) } else { 90.0 };
    let days: i32 = uf::val_of(root, cx, SET_LOG_DAYS).trim().parse().unwrap_or(30);
    s.log_retention_days = if days <= 0 { 30 } else { days.min(3650) };
    s.memory_keep_processes = ail_core::memrel::normalize_keep_names(&[uf::area_val(root, cx, SET_MEM_KEEP)]);
    let tf_bg = uf::val_of(root, cx, SET_TF_BG);
    let tf_tx = uf::val_of(root, cx, SET_TF_TEXT);
    let tf_up = uf::val_of(root, cx, SET_TF_UP);
    let tf_dn = uf::val_of(root, cx, SET_TF_DOWN);
    if !tf_bg.trim().is_empty() {
        s.traffic_custom.bg = tf_bg;
    }
    if !tf_tx.trim().is_empty() {
        s.traffic_custom.text = tf_tx;
    }
    if !tf_up.trim().is_empty() {
        s.traffic_custom.up = tf_up;
    }
    if !tf_dn.trim().is_empty() {
        s.traffic_custom.down = tf_dn;
    }
    s.traffic_custom = s.traffic_custom.sanitized();

    let p1 = uf::area_val(root, cx, SET_AI_PROMPT).trim().to_string();
    let p2 = uf::area_val(root, cx, SET_AI_EDIT).trim().to_string();
    s.ai_prompt = if p1.is_empty() || p1 == ai::DEFAULT_PROMPT.trim() { None } else { Some(p1) };
    s.ai_edit_prompt = if p2.is_empty() || p2 == ai::DEFAULT_EDIT_PROMPT.trim() { None } else { Some(p2) };

    s.language = ail_core::i18n::normalize_lang(&s.language).to_string();
    ail_core::i18n::set_lang(&s.language);
    // 用户可能刚编辑过 config/github-mirrors.json：保存设置时重新加载镜像列表。
    s.github_mirrors = ail_core::mirror::load_config(&root.paths);
    root.settings = s.clone();
    root.settings_draft = s.clone();
    root.settings_backup = None;
    root.settings_open = false;
    root.settings_inputs_loaded = false;
    root.minimize_flag.store(s.minimize_to_tray, std::sync::atomic::Ordering::SeqCst);

    if let Err(e) = root.store.save_settings(&s) {
        root.toast(ail_core::tf!("保存设置失败：{e}"), ToastLevel::Error, cx);
        cx.notify();
        return;
    }
    let sandbox_test = std::env::var("AIL_OFFSCREEN").map(|v| v == "1").unwrap_or(false)
        || std::env::var("AIL_NO_AUTOSTART").map(|v| v == "1").unwrap_or(false);
    if !sandbox_test && !autostart::apply(s.auto_start, &std::env::current_exe().unwrap_or_default()) {
        root.toast(ail_core::i18n::tr("自启项设置失败（可能被系统策略拒绝）").to_string(), ToastLevel::Error, cx);
    }
    let _ = ail_core::logs::purge(&root.paths.log_dir(), s.log_retention_days);
    root.history_store.set_limit(s.sample_history_max.max(0) as usize);
    if let Ok(mut g) = root.settings_lock.write() {
        *g = s.clone();
    }
    let token = s.github_token.clone().unwrap_or_default();
    if !sandbox_test && !token.is_empty() {
        root.test_github_token(cx);
    }
    crate::float_net::sync_float(root, cx);
    root.toast(ail_core::i18n::tr("设置已保存"), ToastLevel::Ok, cx);
    cx.notify();
}

