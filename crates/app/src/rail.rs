//! 左侧 rail：资源分区 + 服务分区 + 底部时钟。
//!
//! 结构与现役 `app.js` 的 `renderRail()` 一一对应：
//! `div.rail-sec`「资源」→ 4 个 `div.rail-item.rail-res` → `div.rail-head`（标签 + 4 个 `button.rail-mini`）
//! → 若干 `div.rail-item.has-svc`（没有服务时是 `div.rail-empty`）→ `div.rail-clock`。
//! 尺寸、颜色、状态点与服务主题色块全部按 `styles.css` 的现役值。

use std::time::Duration;

use ail_core::models::ServiceDef;
use ail_core::runner::{ServiceStatus, SvcState};
use arc_gpui::gpui_kit::{
    Animation, AnimationExt, AnyElement, BoxShadow, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, div, px,
};

use crate::icons;
use crate::shell::{MiniAction, Root};
use crate::tokens::{self, Palette, RadiusExt};

/// 资源分区四项（`app.js` 的 `RES_*`）。
pub struct ResItem {
    pub id: &'static str,
    pub icon: &'static str,
    pub name: &'static str,
    pub sub: &'static str,
}

pub const RES_ITEMS: [ResItem; 5] = [
    ResItem {
        id: "__overview",
        icon: "gauge",
        name: "CPU、内存、显卡",
        sub: "占用分布 · 服务占用",
    },
    ResItem {
        id: "__netdisk",
        icon: "network",
        name: "网络与磁盘",
        sub: "实时速率 · 磁盘活动",
    },
    ResItem {
        id: "__procs",
        icon: "grid",
        name: "进程",
        sub: "资源明细 · 进程列表",
    },
    ResItem {
        id: "__hardware",
        icon: "chip",
        name: "硬件信息",
        sub: "整机配置 · 外设规格",
    },
    ResItem {
        id: "__remote",
        icon: "external",
        name: "远程控制",
        sub: "手机操控 · 端到端加密",
    },
];

/// `isResId()`
pub fn is_res_id(id: &str) -> bool {
    RES_ITEMS.iter().any(|item| item.id == id)
}

/// 服务主题色 `--svc`（`app.js` 的 `svcThemeStyle`）：
/// 暗色直接用 `accent`；浅色在自动模式下用 `darkenHex(accent, 0.40)`；没有 `accent` 时回落到 `--p`。
pub fn svc_accent(pal: &Palette, def: &ServiceDef) -> Hsla {
    svc_accent_ov(pal, def, None)
}

pub fn svc_accent_ov(pal: &Palette, def: &ServiceDef, ov: Option<&ail_core::models::ServiceOverride>) -> Hsla {
    let mode = ail_core::logos::resolve_accent_mode(def, ov);
    let hex_src = ov.and_then(|o| o.accent.as_deref()).or(def.accent.as_deref());
    let Some(hex) = hex_src.and_then(tokens::parse_hex) else {
        return pal.p;
    };
    if pal.dark || mode == "manual" {
        tokens::c(hex)
    } else {
        tokens::c(tokens::darken_hex(hex, 0.40))
    }
}

/// 整个 rail（`#rail`）。
pub fn rail(
    pal: &Palette,
    defs: &[ServiceDef],
    statuses: &[ServiceStatus],
    selected: Option<&str>,
    updates: &[String],
    overrides: &ail_core::models::OverridesFile,
    logo_paths: &std::collections::HashMap<String, String>,
    entity: &WeakEntity<Root>,
) -> impl IntoElement {
    let mut list = div()
        .id("rail-list")
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .overflow_y_scroll()
        .child(rail_sec(pal, ail_core::i18n::tr("资源"), true));

    for item in RES_ITEMS.iter() {
        list = list.child(res_item(pal, item, selected == Some(item.id), entity));
    }

    list = list.child(rail_head(pal, entity));

    if defs.is_empty() {
        list = list.child(rail_empty(pal));
    } else {
        for (idx, def) in defs.iter().enumerate() {
            let state = statuses
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&def.id))
                .map(|s| s.state)
                .unwrap_or(SvcState::Stopped);
            let active = selected == Some(def.id.as_str());
            let has_update = updates.iter().any(|u| u.eq_ignore_ascii_case(&def.id));
            let ov = crate::drawer::find_ov(overrides, &def.id);
            let logo = logo_paths.get(&def.id.to_lowercase()).map(|s| s.as_str());
            list = list.child(svc_item(pal, def, ov, logo, state, active, has_update, idx, entity));
        }
    }

    div()
        .w(px(tokens::RAIL_W))
        .flex_none()
        .h_full()
        .bg(pal.surface)
        .radius(tokens::R_L)
        .pt(px(10.0))
        .px(px(8.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .overflow_hidden()
        .child(list)

}

/// `.rail-sec`
fn rail_sec(pal: &Palette, text: &'static str, first: bool) -> impl IntoElement {
    div()
        .flex_none()
        .text_size(px(11.5))
        .font_weight(FontWeight::BOLD)
        .text_color(pal.on_surface_dim)
        .pt(px(if first { 4.0 } else { 12.0 }))
        .pr(px(14.0))
        .pb(px(3.0))
        .pl(px(14.0))
        .child(text)
}

/// `.rail-item.rail-res`
fn res_item(
    pal: &Palette,
    item: &ResItem,
    active: bool,
    entity: &WeakEntity<Root>,
) -> impl IntoElement {
    let pal = *pal;
    let id = item.id;
    let e = entity.clone();
    div()
        .id(SharedString::from(format!("rail-res-{id}")))
        .relative()
        .flex()
        .items_center()
        .gap(px(12.0))
        .h(px(52.0))
        .px(px(12.0))
        .flex_none()
        .radius(tokens::R_FULL)
        .cursor_pointer()
        .bg(if active { pal.p_c } else { tokens::transparent() })
        .text_color(if active {
            pal.on_p_c
        } else {
            pal.on_surface_var
        })
        .hover(move |s| {
            s.bg(if active {
                pal.p_c
            } else {
                pal.surface_2
            })
        })
        .on_mouse_down(MouseButton::Left, move |_ev, _w, cx| {
            e.update(cx, |root, cx| {
                root.select(id);
                cx.notify();
            })
            .ok();
        })
        .child(glyph(
            tokens::R_XS,
            if active {
                tokens::mix(pal.on_p_c, tokens::transparent(), 14.0)
            } else {
                pal.surface_3
            },
            if active {
                pal.on_p_c
            } else {
                pal.on_surface_var
            },
            item.icon,
            None,
        ))
        .child(meta(
            ail_core::i18n::tr(item.name).to_string(),
            ail_core::i18n::tr(item.sub).to_string(),
            if active {
                tokens::mix(pal.on_p_c, tokens::transparent(), 68.0)
            } else {
                pal.on_surface_dim
            },
        ))
}

/// `.rail-head`：标签「服务」+ 4 个 `.rail-mini`
fn rail_head(pal: &Palette, entity: &WeakEntity<Root>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .pt(px(4.0))
        .pr(px(4.0))
        .pb(px(4.0))
        .pl(px(12.0))
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.on_surface_dim)
                .pt(px(10.0))
                .pb(px(1.0))
                .child(ail_core::i18n::tr("服务")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(mini_btn(pal, "plus", MiniAction::Add, entity))
                .child(mini_btn(pal, "download", MiniAction::CheckUpdates, entity))
                .child(mini_btn(pal, "refresh", MiniAction::Reload, entity))
                .child(mini_btn(pal, "folder", MiniAction::OpenFolder, entity)),
        )
}

/// `button.rail-mini`（28×28，图标 15px）
fn mini_btn(
    pal: &Palette,
    icon: &'static str,
    action: MiniAction,
    entity: &WeakEntity<Root>,
) -> impl IntoElement {
    let pal = *pal;
    let e = entity.clone();
    let id = format!("rail-mini-{icon}");
    div()
        .id(SharedString::from(id.clone()))
        .group(SharedString::from(id.clone()))
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .radius(tokens::R_FULL)
        .cursor_pointer()
        .text_color(pal.on_surface_dim)
        .hover(move |s| s.bg(pal.surface_2).text_color(pal.on_surface))
        .active(move |s| s.bg(pal.surface_3))
        .on_click(move |_ev, _w, cx| {
            e.update(cx, |root, cx| {
                root.mini(action, cx);
            })
            .ok();
        })
        .child(icons::icon_hover(
            icon,
            15.0,
            pal.on_surface_dim,
            pal.on_surface,
            &id,
            &format!("{id}-ico"),
        ))
}

/// `.rail-empty`
fn rail_empty(pal: &Palette) -> impl IntoElement {
    div()
        .text_size(px(11.5))
        .line_height(px(18.4))
        .text_color(pal.on_surface_dim)
        .py(px(14.0))
        .px(px(12.0))
        .child(ail_core::i18n::tr("config/services 里还没有服务定义 JSON"))
}

/// `.rail-item.has-svc`
fn svc_item(
    pal: &Palette,
    def: &ServiceDef,
    ov: Option<&ail_core::models::ServiceOverride>,
    logo_png: Option<&str>,
    state: SvcState,
    active: bool,
    has_update: bool,
    idx: usize,
    entity: &WeakEntity<Root>,
) -> impl IntoElement {
    let pal = *pal;
    let svc = svc_accent_ov(&pal, def, ov);
    let id_left = def.id.clone();
    let id_right = def.id.clone();
    let e_left = entity.clone();
    let e_right = entity.clone();

    let item_bg = if active {
        tokens::mix(svc, pal.surface_1, 20.0)
    } else {
        tokens::transparent()
    };
    let hover_bg = if active {
        item_bg
    } else {
        tokens::mix(svc, pal.surface_2, 9.0)
    };
    let glyph_bg = tokens::mix(svc, pal.surface_1, if active { 28.0 } else { 18.0 });
    let glyph_ring = tokens::mix(svc, tokens::transparent(), if active { 50.0 } else { 32.0 });

    let mut item = div()
        .id(SharedString::from(format!("rail-svc-{}", def.id)))
        .relative()
        .flex()
        .items_center()
        .gap(px(12.0))
        .h(px(52.0))
        .px(px(12.0))
        .flex_none()
        .radius(tokens::R_FULL)
        .cursor_pointer()
        .bg(item_bg)
        .text_color(if active {
            pal.on_surface
        } else {
            pal.on_surface_var
        })
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, move |_ev, _w, cx| {
            e_left
                .update(cx, |root, cx| {
                    root.select(&id_left);
                    cx.notify();
                })
                .ok();
        })
        .on_mouse_down(MouseButton::Right, move |ev, _w, cx| {
            e_right
                .update(cx, |root, cx| {
                    root.open_ctx(&id_right, ev.position, cx);
                })
                .ok();
        })
        .child(crate::ui_form::svc_glyph(&pal, logo_png, def.icon_or_default(), 30.0, 17.0, svc))
        .child(meta(
            def.name.clone(),
            def.subtitle.clone().unwrap_or_default(),
            pal.on_surface_dim,
        ));

    if active {
        // ::before 左侧指示条：left 3px、垂直居中、3×20、圆角 2px
        item = item.child(
            div()
                .absolute()
                .left(px(3.0))
                .top(px(16.0))
                .w(px(3.0))
                .h(px(20.0))
                .radius(2.0)
                .bg(svc),
        );
    }

    if has_update {
        // .rail-upd：left 37px、top 7px、8×8、#E8912D
        item = item.child(
            div()
                .absolute()
                .left(px(37.0))
                .top(px(7.0))
                .w(px(8.0))
                .h(px(8.0))
                .radius(tokens::R_FULL)
                .bg(tokens::c(0xE8912D)),
        );
    }

    item.child(dot(&pal, state, !active, idx))
}

/// `.glyph`（30×30，图标 17px）。`ring` 是 `inset 0 0 0 1px <color>`。
fn glyph(radius: f32, bg: Hsla, fg: Hsla, icon: &str, ring: Option<Hsla>) -> impl IntoElement {
    let mut g = div()
        .flex_none()
        .w(px(30.0))
        .h(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .radius(radius)
        .bg(bg)
        .text_color(fg);
    if let Some(ring) = ring {
        g = g.shadow(vec![
            BoxShadow::new(px(0.0), px(0.0), ring)
                .blur_radius(px(0.0))
                .spread_radius(px(1.0))
                .inset(),
        ]);
    }
    g.child(icons::icon(icon, 17.0, fg))
}

/// `.meta`（名称 13.5px/500 + 副标题 11px）
fn meta(name: String, sub: String, sub_color: Hsla) -> impl IntoElement {
    div()
        .min_w(px(0.0))
        .flex_1()
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(name),
        )
        .child(
            div()
                .mt(px(1.0))
                .text_size(px(11.0))
                .text_color(sub_color)
                .truncate()
                .child(sub),
        )
}

/// `.dot`（8×8，状态色；running 带 3px 外环，starting 做 1.1s 呼吸）
fn dot(pal: &Palette, state: SvcState, ring: bool, idx: usize) -> AnyElement {
    let (color, opacity) = match state {
        SvcState::Running => (pal.ok, 1.0),
        SvcState::Starting => (pal.warn, 1.0),
        SvcState::Error => (pal.err, 1.0),
        SvcState::Stopping => (pal.warn, 0.6),
        SvcState::Stopped => (pal.on_surface_dim, 1.0),
    };

    let mut d = div()
        .flex_none()
        .w(px(8.0))
        .h(px(8.0))
        .radius(tokens::R_FULL)
        .bg(color)
        .opacity(opacity);

    if ring && matches!(state, SvcState::Running) {
        d = d.shadow(vec![
            BoxShadow::new(
                px(0.0),
                px(0.0),
                tokens::mix(pal.ok, tokens::transparent(), 20.0),
            )
            .blur_radius(px(0.0))
            .spread_radius(px(3.0)),
        ]);
    }

    if matches!(state, SvcState::Starting) {
        // @keyframes pulse：0%/100% opacity 1，50% opacity .35，1.1s 无限循环
        d.with_animation(
            SharedString::from(format!("dot-pulse-{idx}")),
            Animation::new(Duration::from_millis(1100)).repeat(),
            |el, delta| el.opacity(1.0 - 0.65 * (delta * std::f32::consts::PI).sin()),
        )
        .into_any_element()
    } else {
        d.into_any_element()
    }
}
