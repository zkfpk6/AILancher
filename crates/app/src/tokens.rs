//! 设计令牌 —— 与现役 C#/Web UI（`src/ui/styles.css`）逐值一致。
//!
//! 颜色、圆角、阴影、字体与关键尺寸都从这里取；界面层不允许再写死颜色或魔数。
//! 改这里等于改设计，必须先对现役 CSS。

use arc_gpui::gpui_kit::{BoxShadow, Hsla, Rgba, Styled, px, rgb};

/// `--r-xs … --r-full`
pub const R_XS: f32 = 8.0;
pub const R_S: f32 = 12.0;
pub const R_M: f32 = 16.0;
pub const R_L: f32 = 20.0;
pub const R_XL: f32 = 28.0;
pub const R_FULL: f32 = 999.0;

/// `--rail-w` / `--title-h`
pub const RAIL_W: f32 = 244.0;
pub const TITLE_H: f32 = 46.0;

/// `--font` / `--mono` 的首选字体（Windows 自带；中文由 DirectWrite 回退）。
pub const FONT: &str = "Segoe UI Variable Display";
pub const MONO: &str = "Cascadia Mono";

/// `data-seed`：种子名 → 显示名（`app.js` 的 `seedNames`）。
pub const SEEDS: [(&str, &str); 6] = [
    ("violet", "紫罗兰"),
    ("ocean", "深海蓝"),
    ("forest", "森绿"),
    ("amber", "琥珀"),
    ("rose", "玫瑰"),
    ("slate", "石墨"),
];

/// `#RRGGBB` → `Hsla`。
pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 全透明（等同 CSS 的 `transparent`）。
pub fn transparent() -> Hsla {
    alpha(c(0x000000), 0.0)
}

fn parts(h: Hsla) -> (f32, f32, f32, f32) {
    let r: Rgba = h.into();
    (r.r, r.g, r.b, r.a)
}

/// CSS `color-mix(in srgb, a <pct>%, b)`：sRGB 空间、预乘 alpha 插值。
///
/// 与 `transparent` 混合时得到「a 的颜色 + pct 的不透明度」，不会发灰
/// （非预乘插值会把颜色通道一起拉向黑）。
pub fn mix(a: Hsla, b: Hsla, pct: f32) -> Hsla {
    let (ar, ag, ab, aa) = parts(a);
    let (br, bg, bb, ba) = parts(b);
    let t = pct / 100.0;
    let u = 1.0 - t;
    let out_a = aa * t + ba * u;
    if out_a <= f32::EPSILON {
        return Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }
        .into();
    }
    Rgba {
        r: (ar * aa * t + br * ba * u) / out_a,
        g: (ag * aa * t + bg * ba * u) / out_a,
        b: (ab * aa * t + bb * ba * u) / out_a,
        a: out_a,
    }
    .into()
}

/// 只改 alpha（等同 `rgba(...)` 里改最后一档）。
pub fn alpha(h: Hsla, a: f32) -> Hsla {
    let mut r: Rgba = h.into();
    r.a = a;
    r.into()
}

/// 解析 `#RRGGBB`（可省略 `#`）。
pub fn parse_hex(s: &str) -> Option<u32> {
    let t = s.trim().trim_start_matches('#');
    if t.len() != 6 || !t.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(t, 16).ok()
}

/// `app.js` 的 `darkenHex(hex, l)`：保留色相，饱和度夹到 0.42–0.72，亮度固定为 `l`。
///
/// 浅色主题下服务主题色用它从暗色强调色推导（避免浅底浅字）。
pub fn darken_hex(hex: u32, l: f32) -> u32 {
    let r = ((hex >> 16) & 255) as f32 / 255.0;
    let g = ((hex >> 8) & 255) as f32 / 255.0;
    let b = (hex & 255) as f32 / 255.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let s = if mx <= 0.0 { 0.0 } else { d / mx };
    let mut h = 0.0f32;
    if d > 0.0 {
        h = if mx == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if mx == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h *= 60.0;
    }
    let sat = s.clamp(0.42, 0.72);
    let cc = (1.0 - (2.0 * l - 1.0).abs()) * sat;
    let x = cc * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let mm = l - cc / 2.0;
    let (rr, gg, bb) = if h < 60.0 {
        (cc, x, 0.0)
    } else if h < 120.0 {
        (x, cc, 0.0)
    } else if h < 180.0 {
        (0.0, cc, x)
    } else if h < 240.0 {
        (0.0, x, cc)
    } else if h < 300.0 {
        (x, 0.0, cc)
    } else {
        (cc, 0.0, x)
    };
    let to = |q: f32| -> u32 { ((q + mm) * 255.0).round().clamp(0.0, 255.0) as u32 };
    (to(rr) << 16) | (to(gg) << 8) | to(bb)
}

/// 一套主题色（暗/浅 × 种子），字段名对应 CSS 变量。
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_1: Hsla,
    pub surface_2: Hsla,
    pub surface_3: Hsla,
    pub surface_4: Hsla,
    pub on_surface: Hsla,
    pub on_surface_var: Hsla,
    pub on_surface_dim: Hsla,
    pub outline: Hsla,
    pub outline_var: Hsla,
    pub err: Hsla,
    pub err_c: Hsla,
    pub warn: Hsla,
    pub ok: Hsla,
    pub net_down: Hsla,
    pub log_bg: Hsla,
    pub log_line: Hsla,
    pub p: Hsla,
    pub p_c: Hsla,
    pub on_p: Hsla,
    pub on_p_c: Hsla,
}

/// `html[data-theme][data-seed]` → `Palette`。未知种子按 violet。
pub fn palette(dark: bool, seed: &str) -> Palette {
    let base: [u32; 18] = if dark {
        [
            0x0F0E13, 0x17161C, 0x1D1B23, 0x24212B, 0x2C2833, 0x342F3D, // bg surface-1..4
            0xE8E2EC, 0xC4BDD0, 0x8C8698, // on-surface / -var / -dim
            0x48434F, 0x302C38, // outline / -var
            0xFFB4AB, 0x93000A, 0xF5C36B, 0x7ADCA0, 0x7FB2FF, // err err-c warn ok net-down
            0x0A0910, 0x1A1820, // log-bg log-line
        ]
    } else {
        [
            0xF7F4FA, 0xFFFFFF, 0xFBF8FE, 0xF3EDF7, 0xEDE6F2, 0xE6DEEE, 0x1D1A22, 0x4A4553,
            0x7C7688, 0xCBC4D0, 0xE4DDE9, 0xB3261E, 0xF9DEDC, 0x8A5A00, 0x146C3A, 0x1F5FBF,
            0xF5F2FA, 0xF2EFF7,
        ]
    };
    let (p, p_c, on_p, on_p_c) = seed_colors(dark, seed);
    Palette {
        dark,
        bg: c(base[0]),
        surface: c(base[1]),
        surface_1: c(base[2]),
        surface_2: c(base[3]),
        surface_3: c(base[4]),
        surface_4: c(base[5]),
        on_surface: c(base[6]),
        on_surface_var: c(base[7]),
        on_surface_dim: c(base[8]),
        outline: c(base[9]),
        outline_var: c(base[10]),
        err: c(base[11]),
        err_c: c(base[12]),
        warn: c(base[13]),
        ok: c(base[14]),
        net_down: c(base[15]),
        log_bg: c(base[16]),
        log_line: c(base[17]),
        p: c(p),
        p_c: c(p_c),
        on_p: c(on_p),
        on_p_c: c(on_p_c),
    }
}

/// 种子色 `--p / --p-c / --on-p / --on-p-c`。
fn seed_colors(dark: bool, seed: &str) -> (u32, u32, u32, u32) {
    match (dark, seed) {
        (true, "ocean") => (0xA8CBFF, 0x1F4B80, 0x00325B, 0xD5E3FF),
        (true, "forest") => (0x94D8A8, 0x23543A, 0x00391F, 0xB4F1C6),
        (true, "amber") => (0xF2C46D, 0x5F4300, 0x3F2E00, 0xFFE2A8),
        (true, "rose") => (0xF5B0C6, 0x733350, 0x4A1029, 0xFFD9E5),
        (true, "slate") => (0xC3C7CF, 0x42474F, 0x2B3036, 0xDFE2E9),
        (true, _) => (0xCFBCFF, 0x4F378B, 0x381E72, 0xEADDFF),
        (false, "ocean") => (0x2C5D95, 0xD5E3FF, 0xFFFFFF, 0x001B3C),
        (false, "forest") => (0x2E6B47, 0xB4F1C6, 0xFFFFFF, 0x00210F),
        (false, "amber") => (0x775A00, 0xFFE2A8, 0xFFFFFF, 0x251A00),
        (false, "rose") => (0x96466A, 0xFFD9E5, 0xFFFFFF, 0x3D0021),
        (false, "slate") => (0x565B64, 0xDFE2E9, 0xFFFFFF, 0x181C22),
        (false, _) => (0x6750A4, 0xEADDFF, 0xFFFFFF, 0x21005D),
    }
}

/// `--shadow-1 / --shadow-2 / --shadow-3`（CSS 顺序：x y blur spread）。
pub fn shadow(level: u8, dark: bool) -> Vec<BoxShadow> {
    let k = |a: f32| alpha(c(0x000000), a);
    match (level, dark) {
        (1, true) => vec![
            BoxShadow::new(px(0.0), px(1.0), k(0.45)).blur_radius(px(2.0)),
            BoxShadow::new(px(0.0), px(1.0), k(0.28))
                .blur_radius(px(3.0))
                .spread_radius(px(1.0)),
        ],
        (2, true) => vec![
            BoxShadow::new(px(0.0), px(1.0), k(0.5)).blur_radius(px(2.0)),
            BoxShadow::new(px(0.0), px(2.0), k(0.3))
                .blur_radius(px(6.0))
                .spread_radius(px(2.0)),
        ],
        (3, true) => vec![
            BoxShadow::new(px(0.0), px(4.0), k(0.35))
                .blur_radius(px(8.0))
                .spread_radius(px(3.0)),
            BoxShadow::new(px(0.0), px(1.0), k(0.5)).blur_radius(px(3.0)),
        ],
        (1, false) => vec![
            BoxShadow::new(px(0.0), px(1.0), k(0.10)).blur_radius(px(2.0)),
            BoxShadow::new(px(0.0), px(1.0), k(0.06))
                .blur_radius(px(3.0))
                .spread_radius(px(1.0)),
        ],
        (2, false) => vec![
            BoxShadow::new(px(0.0), px(1.0), k(0.10)).blur_radius(px(2.0)),
            BoxShadow::new(px(0.0), px(2.0), k(0.07))
                .blur_radius(px(6.0))
                .spread_radius(px(2.0)),
        ],
        (3, false) => vec![
            BoxShadow::new(px(0.0), px(4.0), k(0.08))
                .blur_radius(px(8.0))
                .spread_radius(px(3.0)),
            BoxShadow::new(px(0.0), px(1.0), k(0.12)).blur_radius(px(3.0)),
        ],
        _ => Vec::new(),
    }
}

/// 火绒风格悬停窗的柔和投影：必须给足窗口透明留白，否则阴影会在窗口边界被硬截断。
pub fn hover_shadow(dark: bool) -> Vec<BoxShadow> {
    let k = |a: f32| alpha(c(0x000000), a);
    if dark {
        vec![
            BoxShadow::new(px(0.0), px(5.0), k(0.42)).blur_radius(px(16.0)).spread_radius(px(0.0)),
            BoxShadow::new(px(0.0), px(2.0), k(0.34)).blur_radius(px(5.0)).spread_radius(px(0.0)),
        ]
    } else {
        vec![
            BoxShadow::new(px(0.0), px(5.0), k(0.20)).blur_radius(px(16.0)).spread_radius(px(0.0)),
            BoxShadow::new(px(0.0), px(2.0), k(0.12)).blur_radius(px(5.0)).spread_radius(px(0.0)),
        ]
    }
}

/// 圆角扩展：GPUI 只给 `rounded_sm/lg/full` 这类固定档位，
/// 设计里的圆角都是具体数值，这里补一个按像素精确设置的入口。
pub trait RadiusExt: Styled + Sized {
    /// 四角统一圆角（px）。
    fn radius(self, r: f32) -> Self {
        let mut this = self;
        let corners = &mut this.style().corner_radii;
        corners.top_left = Some(px(r).into());
        corners.top_right = Some(px(r).into());
        corners.bottom_right = Some(px(r).into());
        corners.bottom_left = Some(px(r).into());
        this
    }

    /// 只改上边两角（px）。
    fn radius_top(self, r: f32) -> Self {
        let mut this = self;
        let corners = &mut this.style().corner_radii;
        corners.top_left = Some(px(r).into());
        corners.top_right = Some(px(r).into());
        this
    }

    /// 只改下边两角（px）。
    fn radius_bottom(self, r: f32) -> Self {
        let mut this = self;
        let corners = &mut this.style().corner_radii;
        corners.bottom_left = Some(px(r).into());
        corners.bottom_right = Some(px(r).into());
        this
    }
}

impl<E: Styled + Sized> RadiusExt for E {}

// ---------------------------------------------------------------------------
// 过渡动画开关（由 Root 每帧按 settings.reduce_animations 写入）
// ---------------------------------------------------------------------------
static ANIM_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_anim_enabled(on: bool) {
    ANIM_ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn anim_enabled() -> bool {
    ANIM_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}
