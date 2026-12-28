// 通用视觉组件：按钮、胶囊、进度条、折线图、环形图。
//
// 数值全部对齐 `styles.css`（v1.4.6 档）；GPUI 没有 CSS 的 transition，
// 图表与进度条每次采样后重绘一次（采样 2 秒一拍，天然无需过渡动画）。

use crate::FluentBuilder;

use arc_gpui::gpui_kit::{
    App, Bounds, ClickEvent, Corners, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, SharedString, StatefulInteractiveElement, Styled, Window,
    canvas, div, fill, point, px, size,
};

use crate::icons;
use crate::tokens::{self, Palette, RadiusExt};

/// 按钮风格（`.btn.filled / .tonal / .outlined / .text`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Filled,
    Tonal,
    Outlined,
    Text,
    Danger,
    DangerFilled,
}

#[track_caller]
pub fn btn(
    pal: &Palette,
    kind: BtnKind,
    icon: Option<&'static str>,
    label: impl Into<String>,
    small: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    // 跨帧必须稳定：GPUI on_click 按 ElementId 在 element_state 中匹配 mouse-down/up。
    // 之前用递增 SEQ 每次 render 换 id，导致本函数产出的按钮点击 100% 不触发。
    let loc = std::panic::Location::caller();
    let label_str = label.into();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hasher::write(&mut hasher, loc.file().as_bytes());
    std::hash::Hasher::write(&mut hasher, &loc.line().to_le_bytes());
    std::hash::Hasher::write(&mut hasher, &loc.column().to_le_bytes());
    std::hash::Hasher::write(&mut hasher, label_str.as_bytes());
    let hid = format!("btn-auto-{:016x}", std::hash::Hasher::finish(&hasher));
    btn_id(pal, hid, kind, icon, label_str, small, enabled, on_click)
}

/// 带显式唯一 id 的按钮（同屏多个按钮时使用，避免 GPUI element id 冲突）。
pub fn btn_id(
    pal: &Palette,
    id: impl Into<String>,
    kind: BtnKind,
    icon: Option<&'static str>,
    label: impl Into<String>,
    small: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pal = *pal;
    let id_s: String = id.into();
    let (bg, fg, border) = match kind {
        BtnKind::Filled => (pal.p, pal.on_p, None),
        BtnKind::Tonal => (pal.p_c, pal.on_p_c, None),
        BtnKind::Outlined => (tokens::transparent(), pal.on_surface_var, Some(pal.outline)),
        BtnKind::Text => (tokens::transparent(), pal.p, None),
        BtnKind::Danger => (tokens::transparent(), pal.err, Some(tokens::mix(pal.err, pal.surface, 45.0))),
        BtnKind::DangerFilled => (pal.err, if pal.dark { tokens::c(0x690005) } else { tokens::c(0xFFFFFF) }, None),
    };
    let label: String = label.into();
    let h = if small { 32.0 } else { 40.0 };
    let fs = if small { 12.5 } else { 13.5 };
    let isz = if small { 15.0 } else { 17.0 };
    let _ = bg;
    let mut el = div()
        .id(SharedString::from(id_s.clone()))
        .group(SharedString::from(format!("g-{id_s}")))
        .h(px(h))
        .px(px(if matches!(kind, BtnKind::Text) { 14.0 } else { 16.0 }))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .radius(tokens::R_FULL)
        .text_size(px(fs))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap();
    if let Some(bc) = border {
        el = el.border_1().border_color(bc).bg(tokens::transparent()).text_color(fg);
    } else {
        el = el.bg(bg).text_color(fg);
    }
    if enabled {
        el = el.cursor_pointer().on_click(on_click).hover(move |s| match kind {
            BtnKind::Filled => s.bg(tokens::mix(pal.on_p, pal.p, 10.0)),
            BtnKind::Tonal => s.bg(tokens::mix(pal.on_p_c, pal.p_c, 12.0)),
            BtnKind::Outlined => s.bg(pal.surface_2).text_color(pal.on_surface),
            BtnKind::Text => s.bg(pal.surface_2),
            BtnKind::Danger => s.bg(tokens::mix(pal.err, pal.surface, 14.0)),
            BtnKind::DangerFilled => s.bg(tokens::mix(if pal.dark { tokens::c(0x000000) } else { tokens::c(0xFFFFFF) }, pal.err, 10.0)),
        });
    } else {
        el = el.opacity(0.42);
    }
    if let Some(ic) = icon {
        el = el.child(icons::icon(ic, isz, fg));
    }
    el.child(div().child(label))
}

/// Material 开关（36×20 轨道 + 18px 滑块）。
pub fn switch(
    pal: &Palette,
    id: impl Into<String>,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pal = *pal;
    let (track, knob_bg, border_c, x) = if on {
        (pal.p, pal.on_p, pal.p, 18.0)
    } else {
        (pal.surface_3, pal.on_surface_var, pal.outline, 2.0)
    };
    div()
        .id(SharedString::from(id.into()))
        .w(px(36.0))
        .h(px(20.0))
        .flex_none()
        .rounded(px(10.0))
        .bg(track)
        .border_1()
        .border_color(border_c)
        .relative()
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .absolute()
                .left(px(x))
                .top(px(0.0))
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(9.0))
                .bg(knob_bg)
                .flex()
                .items_center()
                .justify_center()
                .when(on, |e| e.child(icons::icon("check", 12.0, pal.p))),
        )
}

/// 圆形图标按钮（复制、关闭等）。`size` 为边长，图标 60%。
pub fn icon_btn(
    pal: &Palette,
    id: impl Into<String>,
    icon: &'static str,
    size: f32,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pal = *pal;
    let id: String = id.into();
    let gid = id.clone();
    div()
        .id(SharedString::from(id))
        .group(SharedString::from(gid))
        .w(px(size))
        .h(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .radius(tokens::R_FULL)
        .cursor_pointer()
        .text_color(color)
        .hover(move |s| s.bg(pal.surface_2).text_color(pal.on_surface))
        .on_click(on_click)
        .child(icons::icon(icon, size * 0.6, color))
}

/// 进度条：用 flex 比例分配实现「填充占 pct%」。
pub struct FlexBar;

impl FlexBar {
    /// 用 `flex_grow` 实现按比例分配：填充占 `pct`，剩余透明。
    pub fn render(track: Hsla, pct: f64, color: Hsla, height: f32, radius: f32) -> impl IntoElement {
        let p = pct.clamp(0.0, 100.0) as f32;
        div()
            .w_full()
            .h(px(height))
            .radius(radius)
            .bg(track)
            .flex()
            .overflow_hidden()
            // 父级 overflow_hidden 对圆角的裁剪在部分 GPU/驱动组合下不可靠；
            // 填充条自身也带圆角，保证左端以及 100% 满格时右端都是圆角。
            .child(div().h_full().flex_basis(px(0.0)).flex_grow(p).radius(radius).bg(color))
            .child(div().h_full().flex_basis(px(0.0)).flex_grow((100.0 - p).max(0.001)).bg(tokens::transparent()))
    }
}

/// 小标签（`.ov-temp` / `.hw-chip` / `.disk-media`）。
pub fn pill(pal: &Palette, text: impl Into<String>, fg: Hsla, bg: Hsla, size: f32) -> impl IntoElement {
    let _ = pal;
    div()
        .px(px(9.0))
        .py(px(2.0))
        .radius(999.0)
        .bg(bg)
        .text_color(fg)
        .font_family(tokens::MONO)
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex_none()
        .child(text.into())
}

/// 普通文字节点。
pub fn txt(text: impl Into<String>, size: f32, color: Hsla) -> impl IntoElement {
    div().text_size(px(size)).text_color(color).child(text.into())
}

/// 折线图刻度格式。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SparkFmt {
    Pct,
    Rate,
}

fn fmt_tick(fmt: SparkFmt, v: f64) -> String {
    match fmt {
        SparkFmt::Pct => format!("{}%", v.round() as i64),
        SparkFmt::Rate => short_rate(v),
    }
}

fn short_rate(v: f64) -> String {
    if v >= 1_048_576.0 {
        if v >= 10_485_760.0 {
            format!("{:.0}M/s", v / 1_048_576.0)
        } else {
            format!("{:.1}M/s", v / 1_048_576.0)
        }
    } else if v >= 999.5 {
        format!("{:.0}K/s", v / 1024.0)
    } else {
        format!("{:.0}B/s", v)
    }
}

/// `sparkNiceMax`：向上取到 1/2/5×10^n。
pub fn nice_max(v: f64) -> f64 {
    if !(v > 0.0) {
        return 1024.0;
    }
    let exp = v.log10().floor();
    let base = 10f64.powf(exp);
    let f = v / base;
    let nf = if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    nf * base
}

/// 折线图：右侧 44px 刻度栏（上限 / 一半 / 0，右对齐贴卡片内缘，足够容纳 1000B/s 这类最长刻度），左侧折线 + 12% 面积 + 末端圆点。
///
/// 返回的元素高度由调用方通过外层容器决定（默认 88px）。
pub fn spark(data: &std::collections::VecDeque<f64>, color: Hsla, cap: f64, fmt: SparkFmt, pal: &Palette) -> impl IntoElement {
    let arr: Vec<f64> = if data.is_empty() {
        vec![0.0]
    } else {
        data.iter().map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }).collect()
    };
    let max = if cap > 0.0 {
        cap
    } else {
        let m = arr.iter().cloned().fold(1.0f64, f64::max);
        nice_max(m * 1.1)
    };
    let grid = pal.outline_var;
    let dim = pal.on_surface_dim;
    let canvas_el = canvas(
        move |_b, _w, _cx| {},
        move |bounds: Bounds<arc_gpui::gpui_kit::Pixels>, _, window: &mut Window, _cx: &mut App| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            if w <= 1.0 || h <= 1.0 {
                return;
            }
            let y_t = 6.0f32;
            let y_b = h - 6.0;
            let plot = (y_b - y_t).max(1.0);
            for (i, frac) in [1.0f32, 0.5, 0.0].iter().enumerate() {
                let y = y0 + (y_t + (1.0 - frac) * plot).round() + 0.5;
                let mut pb = PathBuilder::stroke(px(1.0));
                pb.move_to(point(px(x0), px(y)));
                pb.line_to(point(px(x0 + w), px(y)));
                if let Ok(p) = pb.build() {
                    window.paint_path(
                        p,
                        tokens::alpha(grid, if i == 2 { 0.58 } else { 0.36 }),
                    );
                }
            }
            let n = arr.len().max(2) as f32;
            let step = w / (n - 1.0);
            let pt = |v: f64, i: usize| -> (f32, f32) {
                (
                    x0 + i as f32 * step,
                    y0 + y_b - ((v.max(0.0) / max).clamp(0.0, 1.0) as f32) * plot,
                )
            };
            let mut pb = PathBuilder::stroke(px(1.7));
            for (i, v) in arr.iter().enumerate() {
                let (x, y) = pt(*v, i);
                if i == 0 {
                    pb.move_to(point(px(x), px(y)));
                } else {
                    pb.line_to(point(px(x), px(y)));
                }
            }
            if let Ok(p) = pb.build() {
                window.paint_path(p, color);
            }
            let mut pf = PathBuilder::fill();
            for (i, v) in arr.iter().enumerate() {
                let (x, y) = pt(*v, i);
                if i == 0 {
                    pf.move_to(point(px(x), px(y)));
                } else {
                    pf.line_to(point(px(x), px(y)));
                }
            }
            pf.line_to(point(px(x0 + w), px(y0 + y_b)));
            pf.line_to(point(px(x0), px(y0 + y_b)));
            pf.close();
            if let Ok(p) = pf.build() {
                window.paint_path(p, tokens::alpha(color, 0.12));
            }
            let last_i = arr.len().saturating_sub(1);
            let (lx, ly) = pt(arr[last_i], last_i);
            let d = 4.4f32;
            let ly = ly.clamp(y0 + y_t, y0 + y_b);
            let mut q = fill(
                Bounds {
                    origin: point(px(lx - d / 2.0), px(ly - d / 2.0)),
                    size: size(px(d), px(d)),
                },
                color,
            );
            q.corner_radii = Corners::all(px(d / 2.0));
            window.paint_quad(q);
        },
    )
    .flex_1()
    .min_w(px(0.0))
    .h_full();

    let tick = |v: f64| {
        div()
            .font_family(tokens::MONO)
            .text_size(px(9.0))
            .text_color(dim)
            .whitespace_nowrap()
            .child(fmt_tick(fmt, v))
    };
    div()
        .w_full()
        .h(px(88.0))
        .flex()
        .flex_row()
        .items_stretch()
        .gap(px(4.0))
        .child(canvas_el)
        .child(
            div()
                .w(px(44.0))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .justify_between()
                .items_end()
                .child(tick(max))
                .child(tick(max * 0.5))
                .child(tick(0.0)),
        )
}

/// 环形图切片。
#[derive(Clone)]
pub struct Slice {
    pub label: String,
    pub value: f64,
    pub color: Hsla,
}

/// 环形图 + 居中文字（主值 27px 600、副值 11.5px 500）。
pub fn donut(
    size_px: f32,
    slices: Vec<Slice>,
    center_main: String,
    center_sub: String,
    ring_free: Hsla,
    main_color: Hsla,
    sub_color: Hsla,
) -> impl IntoElement {
    let thick = 26.0f32;
    let total: f64 = slices.iter().map(|s| s.value.max(0.0)).sum::<f64>().max(1.0);
    let n = slices.len();
    let canvas_el = canvas(
        move |_b, _w, _cx| {},
        move |bounds: Bounds<arc_gpui::gpui_kit::Pixels>, _, window: &mut Window, _cx: &mut App| {
            let s = f32::from(bounds.size.width);
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            if s <= 1.0 {
                return;
            }
            let cx = x0 + s / 2.0;
            let cy = y0 + s / 2.0;
            let r = (s - thick) / 2.0 - 2.0;
            // 底环
            let mut ring_pts = Vec::with_capacity(73);
            for i in 0..=72 {
                let a = i as f32 / 72.0 * std::f32::consts::TAU;
                ring_pts.push(point(px(cx + r * a.cos()), px(cy + r * a.sin())));
            }
            let mut pb = PathBuilder::stroke(px(thick));
            for (i, p) in ring_pts.iter().enumerate() {
                if i == 0 {
                    pb.move_to(*p);
                } else {
                    pb.line_to(*p);
                }
            }
            pb.close();
            if let Ok(p) = pb.build() {
                window.paint_path(p, ring_free);
            }
            let mut a = -std::f64::consts::FRAC_PI_2;
            let gap = 0.018f64;
            for sl in &slices {
                let frac = sl.value.max(0.0) / total;
                if frac <= 0.0 {
                    continue;
                }
                let a0 = a + if n > 1 { gap } else { 0.0 };
                let a1 = a + frac * std::f64::consts::TAU - if n > 1 { gap } else { 0.0 };
                if a1 > a0 {
                    let steps = (((a1 - a0) as f32) * 48.0).max(3.0) as usize;
                    let mut pb2 = PathBuilder::stroke(px(thick));
                    for i in 0..=steps {
                        let ang = a0 + (a1 - a0) * i as f64 / steps as f64;
                        let x = cx + r * (ang.cos() as f32);
                        let y = cy + r * (ang.sin() as f32);
                        if i == 0 {
                            pb2.move_to(point(px(x), px(y)));
                        } else {
                            pb2.line_to(point(px(x), px(y)));
                        }
                    }
                    if let Ok(p) = pb2.build() {
                        window.paint_path(p, sl.color);
                    }
                }
                a += frac * std::f64::consts::TAU;
            }
        },
    )
    .absolute()
    .left(px(0.0))
    .top(px(0.0))
    .w_full()
    .h_full();

    let mut center = div()
        .absolute()
        .inset(px(0.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(px(27.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(main_color)
                .child(center_main),
        );
    if !center_sub.is_empty() {
        center = center.child(
            div()
                .mt(px(2.0))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(sub_color)
                .child(center_sub),
        );
    }
    div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .child(canvas_el)
        .child(center)
}
