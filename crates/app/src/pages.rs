//! 资源四页 + 服务详情页的公共部分：数据视图、格式化、主区分发、概览页。
//!
//! 对应现役 `app.js` 的 `renderOverview / renderNetView / renderProcView / renderHardware`
//! 与 `updateOverview / updateNetView / updateProcView`，元素与文案逐项对齐。

use std::collections::{HashMap, VecDeque};

use ail_core::hwinfo::HwInfo;
use ail_core::models::{AppSettings, ServiceDef};
use ail_core::monitor::{MonitorSnapshot, ProcSnap, SvcSnap};
use ail_core::runner::{ServiceStatus, SvcState};
use arc_gpui::gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, div, px,
};

use crate::icons;
use crate::rail;
use crate::shell::Root;
use crate::tokens::{self, Palette, RadiusExt};
use crate::widgets::{self, BtnKind, FlexBar, Slice, SparkFmt};

/// 最近约 2 分钟的历史（每 2 秒一个点，最多 60 点）。
#[derive(Default)]
pub struct Hist {
    pub cpu: VecDeque<f64>,
    pub mem: VecDeque<f64>,
    /// 显卡 3D 引擎占用 %（用于「显卡 · 3D」磁贴）。
    pub gpu: VecDeque<f64>,
    /// 显卡显存占用 %（用于「显卡 · 显存」磁贴）。
    pub gpu_mem: VecDeque<f64>,
    pub up: VecDeque<f64>,
    pub down: VecDeque<f64>,
    pub disk: HashMap<String, VecDeque<f64>>,
}

fn push_cap(q: &mut VecDeque<f64>, v: f64) {
    q.push_back(v);
    while q.len() > 60 {
        q.pop_front();
    }
}

impl Hist {
    pub fn push(&mut self, s: &MonitorSnapshot) {
        push_cap(&mut self.cpu, s.cpu);
        push_cap(&mut self.mem, s.mem_pct);
        push_cap(&mut self.gpu, s.gpu.as_ref().map(|g| g.three_d).unwrap_or(0.0));
        let vram_pct = s
            .gpu
            .as_ref()
            .map(|g| if g.mem_total > 0 { g.mem_used as f64 / g.mem_total as f64 * 100.0 } else { 0.0 })
            .unwrap_or(0.0);
        push_cap(&mut self.gpu_mem, vram_pct);
        push_cap(&mut self.up, s.net_up);
        push_cap(&mut self.down, s.net_down);
        for d in &s.disks {
            let q = self.disk.entry(d.name.clone()).or_default();
            push_cap(q, d.active);
        }
    }
    pub fn avg_cpu(&self) -> f64 {
        if self.cpu.is_empty() {
            0.0
        } else {
            self.cpu.iter().sum::<f64>() / self.cpu.len() as f64
        }
    }
}

/// 控制台里的一行日志。
#[derive(Clone)]
pub struct LogLine {
    pub no: usize,
    pub time: String,
    pub text: String,
}

/// 主区渲染所需的只读视图。
pub struct View<'a> {
    pub pal: &'a Palette,
    pub defs: &'a [ServiceDef],
    pub statuses: &'a [ServiceStatus],
    pub snap: &'a MonitorSnapshot,
    pub hist: &'a Hist,
    pub settings: &'a AppSettings,
    pub hw: Option<&'a HwInfo>,
    pub hw_loading: bool,
    pub hw_error: &'a str,
    pub proc_sort: &'a str,
    pub proc_dir: i32,
    pub selected: Option<&'a str>,
    pub entity: WeakEntity<Root>,
    pub log_lines: &'a [LogLine],
    pub log_scroll: &'a arc_gpui::gpui_kit::ScrollHandle,
    pub overrides: &'a ail_core::models::OverridesFile,
    pub logo_paths: &'a HashMap<String, String>,
    pub accents: &'a HashMap<String, String>,
    pub update_states: &'a HashMap<String, ail_core::updates::UpdateStateDto>,
    /// 进程页搜索框（输入实体，由 Root 缓存）与小写查询串。
    pub proc_search: Option<arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState>>,
    pub proc_query: String,
}

impl View<'_> {
    pub fn accent(&self, def: &ServiceDef) -> Hsla {
        if let Some(hex) = self.accents.get(&def.id.to_lowercase()) {
            if crate::drawer::find_ov(self.overrides, &def.id).and_then(|o| o.accent.as_ref()).is_none()
                && ail_core::logos::resolve_accent_mode(def, crate::drawer::find_ov(self.overrides, &def.id)) == "auto"
            {
                if let Some(c) = tokens::parse_hex(hex) {
                    return if self.pal.dark { tokens::c(c) } else { tokens::c(tokens::darken_hex(c, 0.40)) };
                }
            }
        }
        rail::svc_accent_ov(self.pal, def, crate::drawer::find_ov(self.overrides, &def.id))
    }
    pub fn state_of(&self, id: &str) -> SvcState {
        self.statuses
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(id))
            .map(|s| s.state)
            .unwrap_or(SvcState::Stopped)
    }
    pub fn status_of(&self, id: &str) -> Option<&ServiceStatus> {
        self.statuses.iter().find(|s| s.id.eq_ignore_ascii_case(id))
    }
}

pub fn state_color(pal: &Palette, st: SvcState) -> Hsla {
    match st {
        SvcState::Running => pal.ok,
        SvcState::Starting | SvcState::Stopping => pal.warn,
        SvcState::Error => pal.err,
        SvcState::Stopped => pal.on_surface_dim,
    }
}

/// 状态圆点（`.dot`）。
pub fn dot(pal: &Palette, st: SvcState, size: f32) -> impl IntoElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_none()
        .radius(999.0)
        .bg(state_color(pal, st))
}

// ---------------------------------------------------------------- 格式化

pub fn fmt_bytes(n: f64) -> String {
    if !n.is_finite() {
        return "—".into();
    }
    let mut n = n.max(0.0);
    let u = ["B", "KB", "MB", "GB", "TB"];
    let mut i = 0usize;
    while n >= 1024.0 && i < u.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n:.0} {}", u[i])
    } else if n >= 100.0 {
        format!("{n:.0} {}", u[i])
    } else {
        format!("{n:.1} {}", u[i])
    }
}

pub fn fmt_rate(v: f64) -> String {
    let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
    if v < 1024.0 {
        format!("{v:.0} B/s")
    } else if v < 1024.0 * 1024.0 {
        format!("{:.1} KB/s", v / 1024.0)
    } else {
        format!("{:.2} MB/s", v / 1024.0 / 1024.0)
    }
}

pub fn fmt_uptime(sec: f64) -> String {
    let sec = sec.max(0.0) as u64;
    let d = sec / 86400;
    let h = (sec % 86400) / 3600;
    let m = (sec % 3600) / 60;
    if d > 0 {
        ail_core::tf!("{d} 天 {h} 小时")
    } else if h > 0 {
        ail_core::tf!("{h} 小时 {m} 分")
    } else {
        ail_core::tf!("{m} 分")
    }
}

pub fn fmt_pct(n: f64, d: usize) -> String {
    if !n.is_finite() {
        "—".into()
    } else {
        format!("{n:.d$}%")
    }
}

pub fn fmt_gb(bytes: f64) -> String {
    format!("{:.1} GB", bytes / 1_073_741_824.0)
}

pub fn fmt_mb(bytes: f64) -> String {
    if bytes >= 1_073_741_824.0 {
        format!("{:.1} GB", bytes / 1_073_741_824.0)
    } else {
        format!("{:.0} MB", bytes / 1_048_576.0)
    }
}

/// Unix 毫秒 → 本地（UTC+8）`HH:MM:SS`。
pub fn fmt_clock_ms(ts: f64) -> String {
    let secs = (ts / 1000.0).floor() as i64;
    let local = secs + 8 * 3600;
    let s = local.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

// ---------------------------------------------------------------- 颜色工具（扇形图配色）

fn hsla_hex(h: Hsla) -> u32 {
    let r: Rgba = h.into();
    let to = |v: f32| -> u32 { (v.clamp(0.0, 1.0) * 255.0).round() as u32 };
    (to(r.r) << 16) | (to(r.g) << 8) | to(r.b)
}

fn hex_to_hsl(hex: u32) -> (f32, f32, f32) {
    let r = ((hex >> 16) & 255) as f32 / 255.0;
    let g = ((hex >> 8) & 255) as f32 / 255.0;
    let b = (hex & 255) as f32 / 255.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let l = (mx + mn) / 2.0;
    let mut h = 0.0f32;
    let mut s = 0.0f32;
    if d > 0.0 {
        s = d / (1.0 - (2.0 * l - 1.0).abs());
        if mx == r {
            h = (g - b) / d + if g < b { 6.0 } else { 0.0 };
        } else if mx == g {
            h = (b - r) / d + 2.0;
        } else {
            h = (r - g) / d + 4.0;
        }
        h *= 60.0;
    }
    ((h + 360.0) % 360.0, s, l)
}

fn hsl_to_hex(mut h: f32, s: f32, l: f32) -> u32 {
    h = ((h % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let to = |q: f32| -> u32 { ((q + m) * 255.0).round().clamp(0.0, 255.0) as u32 };
    (to(r) << 16) | (to(g) << 8) | to(b)
}

fn hue_dist(a: f32, b: f32) -> f32 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 { 360.0 - d } else { d }
}

/// `ovChartColor`：按服务顺序做最小色相间距调整，只影响图表扇区/图例。
pub fn chart_colors(v: &View) -> HashMap<String, Hsla> {
    let mut used: Vec<f32> = Vec::new();
    let mut map = HashMap::new();
    for def in v.defs {
        let base = v.accent(def);
        let (mut h, sat, mut l) = hex_to_hsl(hsla_hex(base));
        let mut tries = 0;
        while used.iter().any(|u| hue_dist(*u, h) < 26.0) && tries < 12 {
            h = (h + 37.0) % 360.0;
            tries += 1;
            l = (l + if tries % 2 == 1 { 0.06 } else { -0.03 }).clamp(0.34, 0.62);
        }
        used.push(h);
        map.insert(def.id.clone(), tokens::c(hsl_to_hex(h, sat.max(0.45), l)));
    }
    map
}

// ---------------------------------------------------------------- 主区入口

pub fn main(v: &View) -> AnyElement {
    match v.selected.unwrap_or("") {
        "__overview" => overview(v),
        "__netdisk" => crate::page_net::render(v),
        "__procs" => crate::page_procs::render(v),
        "__hardware" => crate::page_hw::render(v),
        "" => empty_state(v.pal).into_any_element(),
        _ => crate::page_svc::render(v),
    }
}

/// `.empty`
pub fn empty_state(pal: &Palette) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.0))
        .text_color(pal.on_surface_dim)
        .child(div().opacity(0.28).child(icons::empty_mark(46.0, pal.on_surface_dim)))
        .child(div().text_size(px(13.0)).child(ail_core::i18n::tr("选择左侧服务")))
}

// ---------------------------------------------------------------- 概览页

const OV_CARD_NOTE: &str =
    "各服务（按服务主题色）+ 占用前 5 的进程 + 其他进程 + 空闲 · 总量 = 已占用 / 总量";

pub fn page_head(
    pal: &Palette,
    title: &str,
    sub: String,
    actions: Vec<AnyElement>,
) -> impl IntoElement {
    let mut acts = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .pt(px(2.0))
        .flex_none();
    for a in actions {
        acts = acts.child(a);
    }
    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(16.0))
        .mb(px(4.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface)
                        .line_height(px(26.0))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt(px(5.0))
                        .text_size(px(12.5))
                        .text_color(pal.on_surface_dim)
                        .child(sub),
                ),
        )
        .child(acts)
}

pub fn sec_head(pal: &Palette, title: &str, hint: &str) -> impl IntoElement {
    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_row()
        .items_baseline()
        .gap(px(10.0))
        .mt(px(4.0))
        .mb(px(4.0))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.on_surface)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(pal.on_surface_dim)
                .child(hint.to_string()),
        )
}

struct DimDef {
    key: &'static str,
    title: &'static str,
    sub: &'static str,
    bytes: bool,
    need_gpu: bool,
    min_p: f64,
    min_s: f64,
}

const DIMS: [DimDef; 5] = [
    DimDef { key: "cpu", title: "CPU", sub: "CPU 占用 · 全部核心", bytes: false, need_gpu: false, min_p: 0.3, min_s: 0.3 },
    DimDef { key: "mem", title: "内存", sub: "物理内存 · 已用 / 总计", bytes: true, need_gpu: false, min_p: 32.0 * 1_048_576.0, min_s: 8.0 * 1_048_576.0 },
    DimDef { key: "gpuMem", title: "显存", sub: "显卡专用显存 · 已用 / 总计", bytes: true, need_gpu: true, min_p: 16.0 * 1_048_576.0, min_s: 4.0 * 1_048_576.0 },
    DimDef { key: "gpuShared", title: "共享显存", sub: "显卡共享内存 · 已用 / 总计", bytes: true, need_gpu: true, min_p: 16.0 * 1_048_576.0, min_s: 4.0 * 1_048_576.0 },
    DimDef { key: "gpu3d", title: "3D 占用", sub: "显卡 3D 引擎 · 渲染占用", bytes: false, need_gpu: true, min_p: 0.2, min_s: 0.2 },
];

fn dim_cap_used(k: &str, s: &MonitorSnapshot) -> (f64, f64) {
    match k {
        "cpu" => (100.0, s.cpu.max(0.0)),
        "mem" => (s.mem_total.max(1) as f64, s.mem_used as f64),
        "gpuMem" => {
            let g = s.gpu.as_ref();
            (
                g.map(|g| g.mem_total.max(1) as f64).unwrap_or(1.0),
                g.map(|g| g.mem_used as f64).unwrap_or(0.0),
            )
        }
        "gpuShared" => {
            let g = s.gpu.as_ref();
            (
                g.map(|g| g.shared_total.max(1) as f64).unwrap_or(1.0),
                g.map(|g| g.shared_used as f64).unwrap_or(0.0),
            )
        }
        _ => (100.0, s.gpu.as_ref().map(|g| g.three_d).unwrap_or(0.0)),
    }
}

fn dim_svc_val(k: &str, sn: &SvcSnap) -> f64 {
    match k {
        "cpu" => sn.cpu,
        "mem" => sn.mem as f64,
        "gpuMem" => sn.gpu_mem as f64,
        "gpuShared" => sn.gpu_shared as f64,
        _ => sn.gpu_3d,
    }
}

fn dim_proc_val(k: &str, p: &ProcSnap) -> f64 {
    match k {
        "cpu" => p.cpu,
        "mem" => p.mem as f64,
        "gpuMem" => p.gpu_mem as f64,
        "gpuShared" => p.gpu_shared as f64,
        _ => p.gpu_3d,
    }
}

pub fn fmt_dim(d: &DimDef, v: f64) -> String {
    let _ = d.need_gpu;
    if d.bytes {
        fmt_bytes(v)
    } else if v >= 100.0 {
        "100%".into()
    } else if v >= 10.0 {
        format!("{v:.0}%")
    } else {
        format!("{v:.1}%")
    }
}

fn ov_slices(v: &View, d: &DimDef, colors: &HashMap<String, Hsla>) -> (Vec<Slice>, f64, f64) {
    let s = v.snap;
    let pal = v.pal;
    let (cap, used) = dim_cap_used(d.key, s);
    let procs_cols: [Hsla; 5] = if pal.dark {
        [
            tokens::c(0x7FA6D9),
            tokens::c(0x9A8BD6),
            tokens::c(0xC58FB8),
            tokens::c(0x7BB9AA),
            tokens::c(0xC9A870),
        ]
    } else {
        [
            tokens::c(0x4C7FBE),
            tokens::c(0x6E5FB0),
            tokens::c(0xAB5E97),
            tokens::c(0x3F8F80),
            tokens::c(0xA07C3A),
        ]
    };
    let other_col = if pal.dark { tokens::c(0x6E6A78) } else { tokens::c(0xB7AFC4) };
    let free_col = if pal.dark { tokens::c(0x2C2837) } else { tokens::c(0xE7E0EF) };

    let mut list: Vec<Slice> = Vec::new();
    for def in v.defs {
        let val = s
            .services
            .iter()
            .find(|x| x.id.eq_ignore_ascii_case(&def.id))
            .map(|sn| dim_svc_val(d.key, sn))
            .unwrap_or(0.0);
        if val > d.min_s {
            let c = colors.get(&def.id).copied().unwrap_or(pal.p);
            list.push(Slice {
                label: def.name.clone(),
                value: val,
                color: c,
            });
        }
    }
    let svc_sum: f64 = list.iter().map(|x| x.value).sum();
    let mut procs: Vec<&ProcSnap> = s
        .procs
        .iter()
        .filter(|p| p.svc.is_none() && dim_proc_val(d.key, p) > d.min_p)
        .collect();
    procs.sort_by(|a, b| {
        dim_proc_val(d.key, b)
            .partial_cmp(&dim_proc_val(d.key, a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for (i, p) in procs.iter().take(5).enumerate() {
        list.push(Slice {
            label: format!("{} #{}", p.name, p.pid),
            value: dim_proc_val(d.key, p),
            color: procs_cols[i % 5],
        });
    }
    let listed: f64 = list.iter().map(|x| x.value).sum();
    let proc_sum = listed - svc_sum;
    let other = (used - svc_sum - proc_sum).max(0.0);
    if other > d.min_p.max(d.min_s) {
        list.push(Slice {
            label: ail_core::i18n::tr("其他进程").into(),
            value: other,
            color: other_col,
        });
    }
    list.push(Slice {
        label: ail_core::i18n::tr("空闲").into(),
        value: (cap - used).max(0.0),
        color: free_col,
    });
    (list, cap, used)
}

/// 概览页。
pub fn overview(v: &View) -> AnyElement {
    let pal = *v.pal;
    let s = v.snap;
    let entity = v.entity.clone();

    let running = v
        .defs
        .iter()
        .filter(|d| matches!(v.state_of(&d.id), SvcState::Running | SvcState::Starting))
        .count();
    let sub = if s.ts > 0.0 {
        ail_core::tf!(
            "采样于 {} · 每 2 秒刷新 · 运行中 {} / {} 个服务",
            fmt_clock_ms(s.ts),
            running,
            v.defs.len()
        )
    } else {
        ail_core::i18n::tr("等待采样…").to_string()
    };

    let e_hist = entity.clone();
    let b_hist = widgets::btn(&pal, BtnKind::Outlined, Some("history"), ail_core::i18n::tr("采样历史"), false, true, move |_, _, cx| {
        e_hist.update(cx, |root, cx| root.open_history(cx)).ok();
    });
    let e_rel = entity.clone();
    let b_rel = widgets::btn(&pal, BtnKind::Tonal, Some("bolt"), ail_core::i18n::tr("释放内存"), false, true, move |_, _, cx| {
        e_rel.update(cx, |root, cx| root.open_release(cx)).ok();
    });
    let e_stop = entity.clone();
    let b_stop = widgets::btn(
        &pal,
        BtnKind::Outlined,
        Some("stop"),
        ail_core::i18n::tr("停止全部服务"),
        false,
        running > 0,
        move |_, _, cx| {
            e_stop.update(cx, |root, cx| root.stop_all(cx)).ok();
        },
    );

    let mut page = div()
        .id("main-scroll")
        .overflow_y_scroll()
        .size_full()
        .px(px(24.0))
        .pt(px(22.0))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(page_head(
            &pal,
            ail_core::i18n::tr("CPU、内存、显卡"),
            sub,
            vec![b_hist.into_any_element(), b_rel.into_any_element(), b_stop.into_any_element()],
        ))
        .child(sec_head(&pal, ail_core::i18n::tr("占用分布"), ail_core::i18n::tr(OV_CARD_NOTE)));

    page = page.child(trio(v));

    let colors = chart_colors(v);
    let mut donuts = div().w_full().flex_none().grid().grid_cols(2).gap(px(14.0));
    for d in DIMS.iter() {
        donuts = donuts.child(donut_card(v, d, &colors));
    }
    page = page.child(donuts);

    page = page.child(sec_head(&pal, ail_core::i18n::tr("服务占用"), ail_core::i18n::tr("点击一行进入该服务")));
    page = page.child(div().w_full().flex_none().child(svc_table(v)));

    page.into_any_element()
}

fn trio(v: &View) -> impl IntoElement {
    let pal = *v.pal;
    let s = v.snap;

    // 三张卡统一结构：上方信息区 flex_1，最底部固定 88px 折线图。
    // 这样无论上方有多少行，CPU / 内存 / 显卡 的折线图与纵轴刻度都严格在同一水平线。
    let card_shell = || {
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(16.0))
            .pt(px(14.0))
            .pb(px(12.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .h_full()
            .min_w(px(0.0))
    };

    // ---- CPU（不显示温度，也不附带传感器来源说明）
    let cpu = s.cpu.max(0.0);
    let mut cpu_meta = String::new();
    if s.cpu_physical_cores > 0 {
        cpu_meta.push_str(&ail_core::tf!("{} 核 {} 线程", s.cpu_physical_cores, s.cores.max(1)));
    } else if s.cores > 0 {
        cpu_meta.push_str(&ail_core::tf!("{} 线程", s.cores));
    }
    if !cpu_meta.is_empty() {
        cpu_meta.push_str(" · ");
    }
    cpu_meta.push_str(&ail_core::tf!("近 2 分钟平均 {:.1}%", v.hist.avg_cpu()));
    cpu_meta.push_str(&ail_core::tf!(" · 运行 {}", fmt_uptime(s.uptime)));

    let cpu_card = card_shell()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .flex_1()
                .min_h(px(0.0))
                .child(
                    div()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.on_surface_var)
                        .whitespace_nowrap()
                        .child(icons::icon("gauge", 15.0, pal.p))
                        .child("CPU"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(pal.on_surface_var)
                        .truncate()
                        .child(if s.cpu_name.is_empty() { "—".to_string() } else { s.cpu_name.clone() }),
                )
                .child(
                    div()
                        .text_size(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(33.0))
                        .text_color(pal.on_surface)
                        .child(fmt_pct(cpu, 1)),
                )
                .child(div().my(px(4.0)).child(FlexBar::render(pal.surface_3, cpu, pal.p, 8.0, 99.0)))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).truncate().child(cpu_meta)),
        )
        .child(widgets::spark(&v.hist.cpu, pal.p, 100.0, SparkFmt::Pct, &pal));

    // ---- 内存（不显示温度）
    let mem_pct = s.mem_pct;
    let mem_cfg = if s.mem_config.is_empty() {
        ail_core::tf!("{} 物理内存", fmt_gb(s.mem_total as f64))
    } else {
        s.mem_config.clone()
    };
    let mem_meta = ail_core::tf!(
        "{} / {} · 可用 {}",
        fmt_gb(s.mem_used as f64),
        fmt_gb(s.mem_total as f64),
        fmt_gb(s.mem_total.saturating_sub(s.mem_used) as f64)
    );
    let mem_card = card_shell()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .flex_1()
                .min_h(px(0.0))
                .child(
                    div()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.on_surface_var)
                        .whitespace_nowrap()
                        .child(icons::icon("grid", 15.0, pal.p))
                        .child(ail_core::i18n::tr("内存")),
                )
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_var).truncate().child(mem_cfg))
                .child(
                    div()
                        .text_size(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(33.0))
                        .text_color(pal.on_surface)
                        .child(fmt_pct(mem_pct, 1)),
                )
                .child(
                    div()
                        .my(px(4.0))
                        .child(FlexBar::render(pal.surface_3, mem_pct, tokens::c(0x6E7BD9), 8.0, 99.0)),
                )
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).truncate().child(mem_meta)),
        )
        .child(widgets::spark(&v.hist.mem, pal.p, 100.0, SparkFmt::Pct, &pal));

    // ---- 显卡拆成两张与 CPU/内存同构的磁贴：3D 占用、显存占用
    let gpu_color = tokens::c(0x4D9C8E);
    let g = s.gpu.as_ref();
    let gpu_name = g
        .map(|x| x.name.clone())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| ail_core::i18n::tr("未检测到 NVIDIA 显卡").into());
    let gpu_3d = g.map(|x| x.three_d.max(0.0)).unwrap_or(0.0);
    let vram_pct = g
        .map(|x| if x.mem_total > 0 { (x.mem_used as f64 / x.mem_total as f64 * 100.0).clamp(0.0, 100.0) } else { 0.0 })
        .unwrap_or(0.0);
    let vram_big = g
        .map(|x| format!("{} / {}", fmt_gb(x.mem_used as f64), fmt_gb(x.mem_total as f64)))
        .unwrap_or_else(|| "—".into());
    let gpu_3d_meta = match g {
        Some(x) => ail_core::tf!(
            "利用率 {:.0}% · 功耗 {} · 温度 {}",
            x.util,
            if x.power > 0.0 { format!("{:.0} W", x.power) } else { "—".into() },
            if x.temp > 0.0 { format!("{:.0}°C", x.temp) } else { "—".into() }
        ),
        None => ail_core::i18n::tr("未检测到 NVIDIA 显卡").into(),
    };
    let vram_meta = match g {
        Some(x) => ail_core::tf!(
            "占用 {:.1}% · 共享显存 {} / {}",
            vram_pct,
            fmt_mb(x.shared_used as f64),
            fmt_gb(x.shared_total as f64)
        ),
        None => ail_core::i18n::tr("未检测到 NVIDIA 显卡").into(),
    };
    let gpu_head = |label: &'static str| {
        div()
            .h(px(22.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.on_surface_var)
            .whitespace_nowrap()
            .child(icons::icon("bolt", 15.0, gpu_color))
            .child(label)
    };
    let gpu_3d_card = card_shell()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .flex_1()
                .min_h(px(0.0))
                .child(gpu_head(ail_core::i18n::tr("显卡 · 3D")))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_var).truncate().child(gpu_name.clone()))
                .child(
                    div()
                        .text_size(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(33.0))
                        .text_color(pal.on_surface)
                        .child(if g.is_some() { fmt_pct(gpu_3d, 1) } else { "—".into() }),
                )
                .child(div().my(px(4.0)).child(FlexBar::render(pal.surface_3, gpu_3d, gpu_color, 8.0, 99.0)))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).truncate().child(gpu_3d_meta)),
        )
        .child(widgets::spark(&v.hist.gpu, gpu_color, 100.0, SparkFmt::Pct, &pal));
    let vram_card = card_shell()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .flex_1()
                .min_h(px(0.0))
                .child(gpu_head(ail_core::i18n::tr("显卡 · 显存")))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_var).truncate().child(gpu_name))
                .child(
                    div()
                        .text_size(px(28.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(33.0))
                        .text_color(pal.on_surface)
                        .whitespace_nowrap()
                        .child(vram_big),
                )
                .child(div().my(px(4.0)).child(FlexBar::render(pal.surface_3, vram_pct, gpu_color, 8.0, 99.0)))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).truncate().child(vram_meta)),
        )
        .child(widgets::spark(&v.hist.gpu_mem, gpu_color, 100.0, SparkFmt::Pct, &pal));

    div()
        .w_full()
        .flex_none()
        .grid()
        .grid_cols(2)
        .gap(px(14.0))
        .items_stretch()
        .child(cpu_card)
        .child(mem_card)
        .child(gpu_3d_card)
        .child(vram_card)
}

fn donut_card(v: &View, d: &DimDef, colors: &HashMap<String, Hsla>) -> impl IntoElement {
    let pal = *v.pal;
    let (slices, cap, used) = ov_slices(v, d, colors);
    let pct = if cap > 0.0 { (used / cap * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    let pct_str = if pct >= 10.0 { format!("{pct:.0}%") } else { format!("{pct:.1}%") };
    let val_txt = if d.bytes {
        format!("{} / {}", fmt_dim(d, used), fmt_dim(d, cap))
    } else {
        pct_str.clone()
    };
    let center_sub = if d.bytes {
        format!("{} / {}", fmt_gb(used), fmt_gb(cap))
    } else {
        ail_core::tf!("空闲 {:.0}%", 100.0 - pct)
    };
    let free = if pal.dark { tokens::c(0x2C2837) } else { tokens::c(0xE7E0EF) };

    let mut legend = div().flex().flex_col().gap(px(5.0)).flex_1().min_w(px(0.0));
    for sl in &slices {
        let is_free = sl.label == ail_core::i18n::tr("空闲");
        legend = legend.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(10.0)).h(px(10.0)).flex_none().radius(3.0).bg(sl.color))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(if is_free { pal.on_surface_dim } else { pal.on_surface_var })
                        .child(sl.label.clone()),
                )
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(11.0))
                        .text_color(pal.on_surface_dim)
                        .whitespace_nowrap()
                        .child(fmt_dim(d, sl.value)),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(18.0))
        .pt(px(14.0))
        .pb(px(12.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .min_w(px(0.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(8.0))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.on_surface)
                                .whitespace_nowrap()
                                .child(ail_core::i18n::tr(d.title)),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.on_surface_dim)
                                .truncate()
                                .child(ail_core::i18n::tr(d.sub)),
                        ),
                )
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface)
                        .whitespace_nowrap()
                        .child(val_txt),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(18.0))
                .child(widgets::donut(
                    184.0,
                    slices,
                    pct_str,
                    center_sub,
                    free,
                    pal.on_surface,
                    pal.on_surface_dim,
                ))
                .child(legend),
        )
}

fn svc_table(v: &View) -> impl IntoElement {
    let pal = *v.pal;
    let entity = v.entity.clone();
    let th = |s: &'static str| -> AnyElement {
        div()
            .flex()
            .justify_end()
            .text_size(px(11.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.on_surface_dim)
            .child(s)
            .into_any_element()
    };
    let head = div()
        .w_full()
        .grid()
        .grid_cols(6)
        .gap(px(6.0))
        .px(px(14.0))
        .pt(px(9.0))
        .pb(px(9.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.on_surface_dim)
        .bg(pal.surface_2)
        .border_b_1()
        .border_color(pal.outline_var)
        .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("服务")))
        .child(th("CPU"))
        .child(th(ail_core::i18n::tr("内存")))
        .child(th(ail_core::i18n::tr("显存")))
        .child(th(ail_core::i18n::tr("共享显存")))
        .child(th("3D"));

    let mut rows = div().flex().flex_col();
    for def in v.defs.iter() {
        let accent = v.accent(def);
        let st = v.state_of(&def.id);
        let sn = v.snap.services.iter().find(|x| x.id.eq_ignore_ascii_case(&def.id));
        let cpu = sn.map(|x| x.cpu).unwrap_or(0.0);
        let mem = sn.map(|x| x.mem).unwrap_or(0);
        let gm = sn.map(|x| x.gpu_mem).unwrap_or(0);
        let gs = sn.map(|x| x.gpu_shared).unwrap_or(0);
        let g3 = sn.map(|x| x.gpu_3d).unwrap_or(0.0);
        let cell = |txt: String| -> AnyElement {
            div()
                .flex()
                .justify_end()
                .font_family(tokens::MONO)
                .text_size(px(12.0))
                .text_color(pal.on_surface_var)
                .whitespace_nowrap()
                .child(txt)
                .into_any_element()
        };
        let e = entity.clone();
        let id = def.id.clone();
        let row = div()
            .id(SharedString::from(format!("ov-svc-{}", def.id)))
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .cursor_pointer()
            .border_b_1()
            .border_color(pal.outline_var)
            .hover(move |s| s.bg(pal.surface_2))
            .on_click(move |_ev, _w, cx| {
                e.update(cx, |root, cx| {
                    root.select(&id);
                    cx.notify();
                })
                .ok();
            })
            .child(div().w(px(3.0)).flex_none().bg(accent))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .grid()
                    .grid_cols(6)
                    .gap(px(6.0))
                    .items_center()
                    .px(px(11.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(9.0))
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .flex_none()
                                    .radius(7.0)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(tokens::mix(accent, tokens::transparent(), 14.0))
                                    .child(icons::icon(
                                        if def.icon.is_empty() { "cube" } else { &def.icon },
                                        15.0,
                                        accent,
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.on_surface)
                                    .child(if def.name.is_empty() { def.id.clone() } else { def.name.clone() }),
                            )
                            .child(dot(&pal, st, 7.0)),
                    )
                    .child(cell(if cpu > 0.0 { format!("{cpu:.1}%") } else { "—".into() }))
                    .child(cell(if mem > 0 { fmt_bytes(mem as f64) } else { "—".into() }))
                    .child(cell(if gm > 0 { fmt_bytes(gm as f64) } else { "—".into() }))
                    .child(cell(if gs > 0 { fmt_bytes(gs as f64) } else { "—".into() }))
                    .child(cell(if g3 > 0.0 { format!("{g3:.1}%") } else { "—".into() })),
            );
        rows = rows.child(row);
    }
    if v.defs.is_empty() {
        rows = rows.child(
            div()
                .px(px(14.0))
                .py(px(18.0))
                .text_size(px(12.5))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("还没有服务，点左侧「服务」旁的 ＋ 添加一个")),
        );
    }
    div()
        .w_full()
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(head)
        .child(rows)
}