//! 图标 —— 与现役 `src/ui/app.js` 的 `ICONS` 表、`index.html` 的标题栏图标逐路径一致。
//!
//! GPUI 的 `svg()` 把 SVG 当单色蒙版渲染，颜色**只读图标自己身上的 `text_color`**，
//! 不会继承父元素（`compute_style` 从 `Style::default()` 起算），所以每个图标都要显式给颜色。
//! 需要 hover 变色的按钮图标用 `*_hover`：父元素 `.group(name)`，图标 `.group_hover(name, …)`。

use arc_gpui::gpui_kit::{
    Hsla, InteractiveElement, IntoElement, SharedString, StatefulInteractiveElement, Styled, Svg,
    px, svg,
};

/// `ICONS`：名字 → 内部 SVG 片段（viewBox 24×24，线宽 1.8、圆头圆角、无填充）。
pub const ICONS: &[(&str, &str)] = &[
    (
        "cube",
        r#"<path d="M12 2.8l8 4.5v9.4l-8 4.5-8-4.5V7.3z"/><path d="M12 12.2l8-4.6M12 12.2v9.1M12 12.2L4 7.6"/>"#,
    ),
    (
        "chat",
        r#"<path d="M4.6 4h14.8A2.6 2.6 0 0 1 22 6.6v7.6a2.6 2.6 0 0 1-2.6 2.6H9.4L4 21.2v-4.4h.6A2.6 2.6 0 0 1 2 14.2V6.6A2.6 2.6 0 0 1 4.6 4z"/>"#,
    ),
    (
        "key",
        r#"<circle cx="15.2" cy="8.8" r="4.6"/><path d="M12 12.2L3.4 20.8M6.8 17.4l2.4 2.4M9.2 15l2.4 2.4"/>"#,
    ),
    (
        "cloud",
        r#"<path d="M7.2 18.5h9.9a4.1 4.1 0 0 0 .6-8.2 5.7 5.7 0 0 0-10.9-1.1 3.9 3.9 0 0 0 .4 9.3z"/><path d="M12 14.6v-4.2M10.2 12.2L12 10.4l1.8 1.8"/>"#,
    ),
    (
        "search",
        r#"<circle cx="10.6" cy="10.6" r="6.6"/><path d="M15.6 15.6L21 21"/>"#,
    ),
    ("play", r#"<path d="M8.4 5.2l11 6.8-11 6.8z"/>"#),
    (
        "network",
        r#"<circle cx="12" cy="4.8" r="2.4"/><circle cx="5" cy="18.4" r="2.4"/><circle cx="19" cy="18.4" r="2.4"/><path d="M12 7.2v5.4M12 12.6l-5.3 3.9M12 12.6l5.3 3.9"/>"#,
    ),
    ("bolt", r#"<path d="M13.4 2.6L5 13.6h5.6l-.8 7.8 8.4-11h-5.6z"/>"#),
    ("stop", r#"<rect x="6" y="6" width="12" height="12" rx="2.2"/>"#),
    (
        "power",
        r#"<path d="M12 3.4v8.2"/><path d="M6.8 6.6a7.6 7.6 0 1 0 10.4 0"/>"#,
    ),
    (
        "restart",
        r#"<path d="M20.2 12a8.2 8.2 0 1 1-2.6-6"/><path d="M20.4 3.6v5.2h-5.2"/>"#,
    ),
    (
        "refresh",
        r#"<path d="M20 12a8 8 0 1 1-2.4-5.7"/><path d="M20 4v4.6h-4.6"/>"#,
    ),
    (
        "external",
        r#"<path d="M13.4 4.2h6.4v6.4"/><path d="M19.8 4.2l-8.6 8.6"/><path d="M17.4 13.6v6.6a1.8 1.8 0 0 1-1.8 1.8H5.6a1.8 1.8 0 0 1-1.8-1.8V8.4a1.8 1.8 0 0 1 1.8-1.8h6.6"/>"#,
    ),
    (
        "tune",
        r#"<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2.2"/><circle cx="9" cy="17" r="2.2"/>"#,
    ),
    (
        "copy",
        r#"<rect x="8.6" y="8.6" width="11" height="11" rx="2"/><path d="M15.4 5.4H6.4a2 2 0 0 0-2 2v9"/>"#,
    ),
    (
        "folder",
        r#"<path d="M3.4 7.2a2 2 0 0 1 2-2h4l2 2.4h7.2a2 2 0 0 1 2 2v7.6a2 2 0 0 1-2 2H5.4a2 2 0 0 1-2-2z"/>"#,
    ),
    (
        "terminal",
        r#"<path d="M5 7.4l4.4 4.2-4.4 4.2"/><path d="M12.4 16.4h6"/>"#,
    ),
    (
        "doc",
        r#"<path d="M6.4 3.6h8l4.2 4.4v12.4H6.4z"/><path d="M14.2 3.8v4.4h4.4"/><path d="M9.2 12.6h6.4M9.2 16.2h4.4"/>"#,
    ),
    ("chevron", r#"<path d="M9.4 5.6l6.4 6.4-6.4 6.4"/>"#),
    ("check", r#"<path d="M4.6 12.6l4.8 4.8L19.4 7"/>"#),
    (
        "warn",
        r#"<path d="M12 3.6l9 15.6H3z"/><path d="M12 9.4v4.2M12 16.6v.2"/>"#,
    ),
    ("info", r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5.4M12 7.8v.2"/>"#),
    (
        "code",
        r#"<path d="M8.6 7.4L3.4 12l5.2 4.6M15.4 7.4L20.6 12l-5.2 4.6"/>"#,
    ),
    (
        "grid",
        r#"<rect x="3.6" y="3.6" width="7" height="7" rx="1.6"/><rect x="13.4" y="3.6" width="7" height="7" rx="1.6"/><rect x="3.6" y="13.4" width="7" height="7" rx="1.6"/><rect x="13.4" y="13.4" width="7" height="7" rx="1.6"/>"#,
    ),
    (
        "palette",
        r#"<path d="M12 3.4a8.6 8.6 0 0 0 0 17.2c1.5 0 2-.9 2-1.8 0-1.5-1.4-1.6-1.4-3 0-1 .8-1.8 1.9-1.8h2a4.2 4.2 0 0 0 4.1-4.2c0-3.6-3.7-6.4-8.6-6.4z"/><circle cx="7.8" cy="10.6" r="1.1" fill="currentColor" stroke="none"/><circle cx="10" cy="7.4" r="1.1" fill="currentColor" stroke="none"/><circle cx="14.6" cy="7.8" r="1.1" fill="currentColor" stroke="none"/>"#,
    ),
    ("close", r#"<path d="M6.6 6.6l10.8 10.8M17.4 6.6L6.6 17.4"/>"#),
    (
        "eye",
        r#"<path d="M2.6 12S6 5.8 12 5.8 21.4 12 21.4 12 18 18.2 12 18.2 2.6 12 2.6 12z"/><circle cx="12" cy="12" r="2.9"/>"#,
    ),
    (
        "eyeoff",
        r#"<path d="M4 4l16 16"/><path d="M10 6c.65-.13 1.32-.2 2-.2 6 0 9.4 6.2 9.4 6.2a17 17 0 0 1-3.2 4"/><path d="M6.2 7.6A17 17 0 0 0 2.6 12s3.4 6.2 9.4 6.2c1.3 0 2.5-.3 3.6-.7"/><path d="M9.9 9.9a3 3 0 0 0 4.2 4.2"/>"#,
    ),
    (
        "shield",
        r#"<path d="M12 3l7.4 2.8v5.4c0 4.5-3 7.7-7.4 9.6-4.4-1.9-7.4-5.1-7.4-9.6V5.8z"/>"#,
    ),
    (
        "history",
        r#"<path d="M3.6 12a8.4 8.4 0 1 0 2.5-6"/><path d="M3.6 4.4V8h3.6"/><path d="M12 7.8V12l2.8 1.8"/>"#,
    ),
    (
        "save",
        r#"<path d="M5 4h11l3 3v13H5z"/><path d="M8 4v5h7V4"/><rect x="8" y="13" width="8" height="4.6"/>"#,
    ),
    (
        "exit",
        r#"<path d="M10 4.4H6.4a2 2 0 0 0-2 2v11.2a2 2 0 0 0 2 2H10"/><path d="M15 8l4 4-4 4"/><path d="M19 12H9.4"/>"#,
    ),
    (
        "gauge",
        r#"<path d="M4.2 17a8.6 8.6 0 1 1 15.6 0"/><path d="M12 13.6l4.2-4.4"/><circle cx="12" cy="14.2" r="1.4"/><path d="M4.2 17h2M17.8 17h2"/>"#,
    ),
    (
        "download",
        r#"<path d="M12 4v10.2M7.8 10.4L12 14.6l4.2-4.2"/><path d="M4.6 18.6h14.8"/>"#,
    ),
    ("plus", r#"<path d="M12 5v14M5 12h14"/>"#),
    (
        "trash",
        r#"<path d="M4.8 7h14.4M9.4 7V4.6h5.2V7M6.8 7l.9 12.2h8.6L17.2 7"/>"#,
    ),
    ("arrowup", r#"<path d="M12 19V5M6.4 10.6L12 5l5.6 5.6"/>"#),
    ("arrowdown", r#"<path d="M12 5v14M6.4 13.4L12 19l5.6-5.6"/>"#),
    (
        "chip",
        r#"<rect x="7" y="7" width="10" height="10" rx="1.8"/><path d="M9.8 3.4V7M14.2 3.4V7M9.8 17v3.6M14.2 17v3.6M3.4 9.8H7M3.4 14.2H7M17 9.8h3.6M17 14.2h3.6"/>"#,
    ),
    (
        "gpu",
        r#"<rect x="2.8" y="6.2" width="18.4" height="11.6" rx="2.2"/><circle cx="9.8" cy="12" r="3"/><path d="M16 9.8v4.4M18.4 10.8v2.4"/>"#,
    ),
    (
        "board",
        r#"<rect x="4" y="4" width="16" height="16" rx="2.2"/><rect x="7.6" y="7.6" width="5.2" height="5.2" rx="1"/><path d="M16 7.8v2.2M16 14v2.2M7.8 16h2.4"/>"#,
    ),
    (
        "memory",
        r#"<rect x="3.4" y="7" width="17.2" height="10" rx="1.8"/><path d="M7 10.4v3.2M10.2 10.4v3.2M13.4 10.4v3.2M16.6 10.4v3.2M6.4 17v2.2M9.6 17v2.2M12 17v2.2M14.4 17v2.2M17.6 17v2.2"/>"#,
    ),
    (
        "monitor",
        r#"<rect x="3" y="4.4" width="18" height="12" rx="1.8"/><path d="M8.4 20h7.2M12 16.4V20"/>"#,
    ),
    (
        "phone",
        r#"<rect x="6.4" y="2.6" width="11.2" height="18.8" rx="2.8"/><path d="M10.2 18.6h3.6"/>"#,
    ),
    (
        "disk",
        r#"<rect x="4" y="5" width="16" height="14" rx="2.2"/><circle cx="12" cy="12" r="3.4"/><circle cx="12" cy="12" r=".8"/>"#,
    ),
    (
        "windows",
        r#"<path d="M4 5.2l6.8-1v7.2H4zM12.4 4l7.6-1.1v8.5h-7.6zM4 13h6.8v7L4 19zM12.4 13H20v8.1L12.4 20z"/>"#,
    ),
    (
        "spark",
        r#"<path d="M10.4 3.2l1.8 4.8 4.8 1.8-4.8 1.8-1.8 4.8-1.8-4.8L3.8 9.8l4.8-1.8z"/><path d="M18.2 14.4l.9 2.3 2.3.9-2.3.9-.9 2.3-.9-2.3-2.3-.9 2.3-.9z"/>"#,
    ),
];

/// `svg.brand-mark`（线宽 2.3）。
const BRAND_MARK: &str = r#"<path d="M5.6 19L12 5l6.4 14M8.3 14.2h7.4"/>"#;
/// `svg.empty-mark`（实心、无描边）。
const EMPTY_MARK: &str = r#"<path d="M4 17.5V9.2c0-.4.5-.7.9-.4l4 2.6c.4.3.9 0 .9-.4V6.6c0-.5.6-.8 1-.5l8.1 6.1c.4.3.2.9-.3.9H6.9c-.5 0-.7.6-.3.9l2.9 2.2c.4.3.2.9-.3.9H4.6c-.3 0-.6-.2-.6-.6z"/>"#;
/// `svg.i-sun`
const SUN: &str = r#"<circle cx="12" cy="12" r="4.2"/><path d="M12 2.6v2.3M12 19.1v2.3M2.6 12h2.3M19.1 12h2.3M5.4 5.4l1.6 1.6M17 17l1.6 1.6M18.6 5.4L17 7M7 17l-1.6 1.6"/>"#;
/// `svg.i-moon`
const MOON: &str = r#"<path d="M20 14.2A8.4 8.4 0 1 1 9.8 4a6.8 6.8 0 0 0 10.2 10.2z"/>"#;
/// `#btnSettings` 齿轮
const GEAR: &str = r#"<path d="M12 15.4A3.4 3.4 0 1 0 12 8.6a3.4 3.4 0 0 0 0 6.8z"/><path d="M19.4 13c.04-.33.06-.66.06-1s-.02-.67-.06-1l1.9-1.5-1.8-3.1-2.3.9a7.5 7.5 0 0 0-1.7-1L15.2 4h-6.4L8.5 6.3c-.6.25-1.17.58-1.7 1l-2.3-.9L2.7 9.5 4.6 11c-.04.33-.06.66-.06 1s.02.67.06 1l-1.9 1.5 1.8 3.1 2.3-.9c.53.42 1.1.75 1.7 1l.3 2.3h6.4l.3-2.3c.6-.25 1.17-.58 1.7-1l2.3.9 1.8-3.1z"/>"#;
/// `[data-win="min"]`
const WIN_MIN: &str = r#"<path d="M6 12.5h12"/>"#;
/// `[data-win="max"]`
const WIN_MAX: &str = r#"<rect x="6.5" y="6.5" width="11" height="11" rx="1.6"/>"#;
/// `[data-win="close"]`
const WIN_CLOSE: &str = r#"<path d="M7 7l10 10M17 7L7 17"/>"#;
const CHECK_ICON: &str = r#"<path d="M5 12.5l4.4 4.4L19 7.5"/>"#;
const EDIT_ICON: &str = r#"<path d="M4.5 19.5h4l10.8-10.8a2.1 2.1 0 0 0-3-3L5.5 16.5l-1 3z"/><path d="M14.8 7.2l3 3"/>"#;
const CHEV_DOWN: &str = r#"<path d="M6 9.5l6 6 6-6"/>"#;
const CHEV_UP: &str = r#"<path d="M6 14.5l6-6 6 6"/>"#;
const CHEV_RIGHT: &str = r#"<path d="M9.5 6l6 6-6 6"/>"#;

fn doc(inner: &str, stroke_width: f32, solid: bool) -> Vec<u8> {
    let (fill, stroke) = if solid { ("#000", "none") } else { ("none", "#000") };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" \
         fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{stroke_width}\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\">{inner}</svg>"
    )
    .into_bytes()
}

/// `ICONS` 里的线性图标（未知名字回退到 `cube`，与 `ic()` 的缺省一致）。
fn icon_inner(name: &str) -> &'static str {
    match name {
        "close" | "x" => return WIN_CLOSE,
        "gear" | "settings" => return GEAR,
        "check" => return CHECK_ICON,
        "edit" | "pencil" => return EDIT_ICON,
        "chevron_down" | "expand_more" => return CHEV_DOWN,
        "chevron_up" | "expand_less" => return CHEV_UP,
        "chevron_right" => return CHEV_RIGHT,
        "appearance" => return ICONS.iter().find(|(k, _)| *k == "palette").map(|(_, v)| *v).unwrap_or(ICONS[0].1),
        "sliders" => return ICONS.iter().find(|(k, _)| *k == "tune").map(|(_, v)| *v).unwrap_or(ICONS[0].1),
        _ => {}
    }
    ICONS
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| *v)
        .unwrap_or(ICONS[0].1)
}

/// 标题栏图标：`sun` / `moon` / `gear` / `min` / `max` / `close`。
fn titlebar_inner(name: &str) -> &'static str {
    match name {
        "sun" => SUN,
        "moon" => MOON,
        "gear" => GEAR,
        "min" => WIN_MIN,
        "max" => WIN_MAX,
        "close" => WIN_CLOSE,
        _ => GEAR,
    }
}

/// 线性图标（`ICONS` 表）。
pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .data(&doc(icon_inner(name), 1.8, false))
        .size(px(size))
        .text_color(color)
}

/// 按钮里的线性图标：基础色 + 所在分组 hover 时的颜色。
pub fn icon_hover(
    name: &str,
    size: f32,
    base: Hsla,
    hover: Hsla,
    group: &str,
    id: &str,
) -> impl IntoElement {
    svg()
        .data(&doc(icon_inner(name), 1.8, false))
        .size(px(size))
        .text_color(base)
        .id(SharedString::from(id.to_string()))
        .group_hover(SharedString::from(group.to_string()), move |s| {
            s.text_color(hover)
        })
}

/// 标题栏品牌标。
pub fn brand_mark(size: f32, color: Hsla) -> Svg {
    svg()
        .data(&doc(BRAND_MARK, 2.3, false))
        .size(px(size))
        .text_color(color)
}

/// 空态标记（实心）。
pub fn empty_mark(size: f32, color: Hsla) -> Svg {
    svg()
        .data(&doc(EMPTY_MARK, 0.0, true))
        .size(px(size))
        .text_color(color)
}

/// 标题栏图标。
pub fn titlebar(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .data(&doc(titlebar_inner(name), 1.8, false))
        .size(px(size))
        .text_color(color)
}

/// 标题栏按钮图标：基础色 + 所在分组 hover 时的颜色。
pub fn titlebar_hover(
    name: &str,
    size: f32,
    base: Hsla,
    hover: Hsla,
    group: &str,
    id: &str,
) -> impl IntoElement {
    svg()
        .data(&doc(titlebar_inner(name), 1.8, false))
        .size(px(size))
        .text_color(base)
        .id(SharedString::from(id.to_string()))
        .group_hover(SharedString::from(group.to_string()), move |s| {
            s.text_color(hover)
        })
}
