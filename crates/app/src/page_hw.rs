//! 硬件信息页（对应 `renderHardware` / `hwSummaryUi` / `hwSummaryText`）。

use ail_core::hwinfo::HwInfo;
use arc_gpui::gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::icons;
use crate::pages::{self, View};
use crate::tokens::{self, Palette, RadiusExt};
use crate::widgets::{self, BtnKind};

pub fn hw_gb(bytes: f64) -> String {
    if bytes <= 0.0 {
        return "—".into();
    }
    let g = bytes / 1_073_741_824.0;
    if g >= 100.0 {
        format!("{:.0} GB", g)
    } else {
        format!("{:.1} GB", g)
    }
}

fn thousands(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 && !s.starts_with('-') {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn hw_card(
    pal: &Palette,
    icon: &'static str,
    title: &str,
    right: Option<String>,
    span: bool,
    body: Vec<AnyElement>,
) -> AnyElement {
    let mut head = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .min_w(px(0.0))
                .child(icons::icon(icon, 16.0, pal.p))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface_var)
                        .child(title.to_string()),
                ),
        );
    if let Some(r) = right {
        if !r.is_empty() {
            head = head.child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .whitespace_nowrap()
                    .child(r),
            );
        }
    }
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(18.0))
        .py(px(16.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .min_w(px(0.0))
        .child(head);
    if span {
        card = card.col_span(2);
    }
    for b in body {
        card = card.child(b);
    }
    card.into_any_element()
}

fn chip(pal: &Palette, text: &str) -> AnyElement {
    div()
        .flex_none()
        .h(px(22.0))
        .px(px(9.0))
        .radius(999.0)
        .flex()
        .items_center()
        .bg(pal.surface_3)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.on_surface_var)
        .whitespace_nowrap()
        .child(text.to_string())
        .into_any_element()
}

fn hero(pal: &Palette, title: &str, sub: String) -> AnyElement {
    let mut h = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w(px(0.0))
        .child(
            div()
                .text_size(px(19.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.on_surface)
                .line_height(px(25.0))
                .child(title.to_string()),
        );
    if !sub.is_empty() {
        h = h.child(
            div()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .line_height(px(18.0))
                .child(sub),
        );
    }
    h.into_any_element()
}

fn rows_block(pal: &Palette, rows: Vec<(&'static str, String)>) -> Option<AnyElement> {
    let rows: Vec<_> = rows.into_iter().filter(|(_, v)| !v.is_empty()).collect();
    if rows.is_empty() {
        return None;
    }
    let mut col = div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(pal.outline_var)
        .pt(px(3.0));
    for (k, val) in rows {
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .justify_between()
                .gap(px(16.0))
                .py(px(7.0))
                .border_b_1()
                .border_color(pal.outline_var)
                .text_size(px(12.0))
                .child(
                    div()
                        .flex_none()
                        .text_color(pal.on_surface_dim)
                        .child(k),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.on_surface)
                        .child(val),
                ),
        );
    }
    Some(col.into_any_element())
}

fn specs_grid(pal: &Palette, specs: Vec<(&'static str, String)>, four: bool) -> Option<AnyElement> {
    let specs: Vec<_> = specs.into_iter().filter(|(_, v)| !v.is_empty()).collect();
    if specs.is_empty() {
        return None;
    }
    let cols = if four { 4u16 } else { 2u16 };
    let mut g = div()
        .w_full()
        .grid()
        .grid_cols(cols)
        .gap(px(12.0))
        .border_t_1()
        .border_color(pal.outline_var)
        .pt(px(12.0));
    for (label, val) in specs {
        g = g.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(pal.on_surface_dim)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.on_surface)
                        .truncate()
                        .child(val),
                ),
        );
    }
    Some(g.into_any_element())
}

struct SummaryItem {
    icon: &'static str,
    label: &'static str,
    main: String,
    sub: Vec<String>,
}

fn s_item(_pal: &Palette, icon: &'static str, label: &'static str, main: String, sub: Vec<String>) -> SummaryItem {
    let sub: Vec<String> = sub.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let main = main.trim().to_string();
    SummaryItem {
        icon,
        label,
        main: if main.is_empty() { "—".into() } else { main },
        sub,
    }
}

/// 概要一览单列摘要条目。
fn summary_ui(pal: &Palette, d: &HwInfo) -> Vec<SummaryItem> {
    let mut items: Vec<SummaryItem> = Vec::new();
    let sys = d.system.clone().unwrap_or_default();
    let sys_name = [sys.name.as_str(), sys.edition.as_str(), sys.architecture.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let sys_ver = [
        if !sys.build.is_empty() {
            if sys.display_version.is_empty() {
                ail_core::tf!("版本号 {}", sys.build)
            } else {
                ail_core::tf!("版本号 {}（{}）", sys.build, sys.display_version)
            }
        } else {
            String::new()
        },
        if d.computer_name.is_empty() {
            String::new()
        } else {
            ail_core::tf!("计算机名 {}", d.computer_name)
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    items.push(s_item(
        pal,
        "windows",
        ail_core::i18n::tr("系统"),
        sys_name,
        if sys_ver.is_empty() { vec![] } else { vec![sys_ver] },
    ));

    if let Some(c) = d.cpu.as_ref() {
        let sub_parts = [
            c.manufacturer.clone(),
            if c.cores > 0 || c.threads > 0 {
                ail_core::tf!("{} 核 {} 线程", c.cores, c.threads)
            } else {
                String::new()
            },
            c.process.clone().unwrap_or_default(),
            if c.max_clock_mhz > 0 {
                ail_core::tf!("最高 {:.2} GHz", c.max_clock_mhz as f64 / 1000.0)
            } else {
                String::new()
            },
            if c.l3_cache_kb > 0 {
                format!("L3 {} MB", (c.l3_cache_kb as f64 / 1024.0).round() as i64)
            } else {
                String::new()
            },
            c.codename.as_ref().map(|x| ail_core::tf!("代号 {x}")).unwrap_or_default(),
            if c.socket.is_empty() { String::new() } else { ail_core::tf!("插槽 {}", c.socket) },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        items.push(s_item(
            pal,
            "chip",
            ail_core::i18n::tr("处理器"),
            if c.name.is_empty() { ail_core::i18n::tr("未知处理器").into() } else { c.name.clone() },
            vec![sub_parts],
        ));
    }

    if let Some(g) = d.gpu.as_ref() {
        let head = [
            g.name.clone(),
            if g.chip.is_empty() { String::new() } else { format!("({})", g.chip) },
            if g.partner.is_empty() { String::new() } else { format!("[{}]", g.partner) },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        let vram = if let Some(mg) = g.memory_gb {
            format!("{mg} GB{}", if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) })
        } else if g.memory_total_bytes > 0 {
            format!(
                "{}{}",
                hw_gb(g.memory_total_bytes as f64),
                if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) }
            )
        } else {
            String::new()
        };
        let sub = [
            g.cores.map(|c| ail_core::tf!("流处理器 {}", thousands(c as i64))).unwrap_or_default(),
            if vram.is_empty() || vram == "—" { String::new() } else { ail_core::tf!("显存 {vram}") },
            g.bus_width.map(|w| format!("{w}-bit")).unwrap_or_default(),
            g.architecture.clone(),
            g.power_limit_w.map(|w| ail_core::tf!("功耗上限 {w:.0} W")).unwrap_or_default(),
            g.pcie_gen.map(|pg| format!("PCIe {pg}.0 × {}", g.pcie_width.unwrap_or(0))).unwrap_or_default(),
            if g.driver_version.is_empty() { String::new() } else { ail_core::tf!("驱动 {}", g.driver_version) },
            if g.vbios.is_empty() { String::new() } else { format!("VBIOS {}", g.vbios) },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        items.push(s_item(pal, "gpu", ail_core::i18n::tr("显卡"), if head.is_empty() { "—".into() } else { head }, vec![sub]));
    }

    if let Some(b) = d.board.as_ref().filter(|b| !b.product.is_empty() || !b.manufacturer.is_empty()) {
        let sub = [
            if b.chipset.is_empty() { String::new() } else { ail_core::tf!("芯片组 {}", b.chipset) },
            if b.bios_version.is_empty() {
                String::new()
            } else {
                format!("BIOS {}", [b.bios_version.clone(), b.bios_date.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" / "))
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        items.push(s_item(
            pal,
            "board",
            ail_core::i18n::tr("主板"),
            format!("{} {}", b.manufacturer, b.product).trim().to_string(),
            vec![sub],
        ));
    }

    if let Some(m) = d.memory.as_ref().filter(|m| m.total_bytes > 0) {
        let meta = [
            m.channel.clone(),
            m.generation.clone(),
            if m.speed_mt_s > 0 { format!("{} MT/s", m.speed_mt_s) } else { String::new() },
            if m.module_count > 0 { ail_core::tf!("{} 条", m.module_count) } else { String::new() },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let mut subs = vec![meta];
        for mm in &m.modules {
            let t = [
                mm.manufacturer.clone(),
                mm.kind.clone(),
                if mm.capacity_bytes > 0 { hw_gb(mm.capacity_bytes as f64) } else { String::new() },
                if mm.speed_mt_s > 0 { format!("{} MT/s", mm.speed_mt_s) } else { String::new() },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            if !t.is_empty() {
                subs.push(t);
            }
        }
        items.push(s_item(pal, "memory", ail_core::i18n::tr("内存"), hw_gb(m.total_bytes as f64), subs));
    }

    if !d.monitors.is_empty() {
        let mut lines = Vec::new();
        for (i, mo) in d.monitors.iter().enumerate() {
            let parts = [
                mo.resolution.clone(),
                if mo.refresh_rate > 0 { format!("{} Hz", mo.refresh_rate) } else { String::new() },
                if mo.size_inch > 0.0 { ail_core::tf!("{:.1} 英寸", mo.size_inch) } else { String::new() },
                if mo.year > 0 {
                    ail_core::tf!("{} 年第 {} 周", mo.year, if mo.week > 0 { mo.week.to_string() } else { "—".into() })
                } else {
                    String::new()
                },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            let p = if parts.is_empty() { "—".to_string() } else { parts };
            lines.push(if d.monitors.len() > 1 { format!("{}. {}", i + 1, p) } else { p });
        }
        items.push(s_item(
            pal,
            "monitor",
            if d.monitors.len() > 1 { ail_core::i18n::tr("显示器") } else { ail_core::i18n::tr("显示器") },
            d.monitors[0].name.clone(),
            lines,
        ));
    }

    if !d.disks.is_empty() {
        let main = if d.disks.len() == 1 {
            if d.disks[0].model.is_empty() { ail_core::i18n::tr("磁盘").into() } else { d.disks[0].model.clone() }
        } else {
            ail_core::tf!("{} 块存储设备", d.disks.len())
        };
        let lines: Vec<String> = d
            .disks
            .iter()
            .map(|dk| {
                [
                    if d.disks.len() > 1 { dk.model.clone() } else { String::new() },
                    if dk.drive_letter.is_empty() { String::new() } else { format!("{}:", dk.drive_letter) },
                    if dk.size_gb > 0 { format!("{} GB", dk.size_gb) } else { String::new() },
                    dk.media.clone(),
                    dk.bus.clone(),
                ]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
            })
            .filter(|s| !s.is_empty())
            .collect();
        items.push(s_item(pal, "disk", ail_core::i18n::tr("存储设备"), main, lines));
    }
    items
}

/// 概要纯文本（`hwSummaryText`，剪贴板用）。
pub fn summary_text(d: &HwInfo) -> String {
    let mut l: Vec<String> = vec![
        "========================================".into(),
        "     AILancher Hardware Overview".into(),
        "========================================".into(),
        String::new(),
    ];
    let sys = d.system.clone().unwrap_or_default();
    let sys_name = [sys.name.as_str(), sys.edition.as_str(), sys.architecture.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let sys_ver = if sys.build.is_empty() {
        String::new()
    } else if sys.display_version.is_empty() {
        ail_core::tf!("版本号 {}", sys.build)
    } else {
        ail_core::tf!("版本号 {} ({})", sys.build, sys.display_version)
    };
    if !sys_name.is_empty() || !sys_ver.is_empty() {
        l.push(ail_core::tf!("## 系统： {}", [sys_name, sys_ver].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")));
    }
    if let Some(c) = d.cpu.as_ref() {
        let mut parts = Vec::new();
        if c.cores > 0 || c.threads > 0 {
            parts.push(ail_core::tf!("{} 核 {} 线程", if c.cores > 0 { c.cores.to_string() } else { "—".into() }, if c.threads > 0 { c.threads.to_string() } else { "—".into() }));
        }
        if let Some(p) = c.process.as_ref() {
            parts.push(p.clone());
        }
        if c.max_clock_mhz > 0 {
            parts.push(ail_core::tf!("最高 {:.2} GHz", c.max_clock_mhz as f64 / 1000.0));
        }
        if c.l3_cache_kb > 0 {
            parts.push(format!("L3 {} MB", (c.l3_cache_kb as f64 / 1024.0).round() as i64));
        }
        if let Some(x) = c.codename.as_ref() {
            parts.push(ail_core::tf!("代号 {x}"));
        }
        if !c.socket.is_empty() {
            parts.push(ail_core::tf!("插槽 {}", c.socket));
        }
        let head = [c.name.clone(), c.manufacturer.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" / ");
        l.push(ail_core::tf!("## 处理器： {}{}", head, if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(" · ")) }));
    }
    if let Some(g) = d.gpu.as_ref() {
        let head = [
            g.name.clone(),
            if g.chip.is_empty() { String::new() } else { format!("({})", g.chip) },
            if g.partner.is_empty() { String::new() } else { format!("[{}]", g.partner) },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        let vram = if let Some(mg) = g.memory_gb {
            format!("{mg} GB{}", if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) })
        } else if g.memory_total_bytes > 0 {
            let _ = &g.memory_type;
            format!("{}{}", hw_gb(g.memory_total_bytes as f64), if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) })
        } else {
            String::new()
        };
        let mut parts = Vec::new();
        if let Some(c) = g.cores {
            parts.push(ail_core::tf!("流处理器 {}", thousands(c as i64)));
        }
        if !vram.is_empty() && vram != "—" {
            parts.push(ail_core::tf!("显存 {vram}"));
        }
        if let Some(w) = g.bus_width {
            parts.push(format!("{w}-bit"));
        }
        if !g.architecture.is_empty() {
            parts.push(g.architecture.clone());
        }
        if let Some(w) = g.power_limit_w {
            parts.push(ail_core::tf!("功耗上限 {w:.0} W"));
        }
        if let Some(pg) = g.pcie_gen {
            parts.push(format!("PCIe {pg}.0 × {}", g.pcie_width.unwrap_or(0)));
        }
        if !g.driver_version.is_empty() {
            parts.push(ail_core::tf!("驱动 {}", g.driver_version));
        }
        if !g.vbios.is_empty() {
            parts.push(format!("VBIOS {}", g.vbios));
        }
        l.push(ail_core::tf!("## 显卡： {}{}", head, if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(" · ")) }));
    }
    if let Some(b) = d.board.as_ref().filter(|b| !b.product.is_empty() || !b.manufacturer.is_empty()) {
        let mut parts = Vec::new();
        if !b.chipset.is_empty() {
            parts.push(ail_core::tf!("芯片组 {}", b.chipset));
        }
        if !b.bios_version.is_empty() {
            parts.push(format!("BIOS {}", [b.bios_version.clone(), b.bios_date.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" / ")));
        }
        l.push(ail_core::tf!("## 主板： {}{}", format!("{} {}", b.manufacturer, b.product).trim(), if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(" · ")) }));
    }
    if let Some(m) = d.memory.as_ref().filter(|m| m.total_bytes > 0) {
        let meta = [
            m.channel.clone(),
            m.generation.clone(),
            if m.speed_mt_s > 0 { format!("{} MT/s", m.speed_mt_s) } else { String::new() },
            if m.module_count > 0 { ail_core::tf!("{} 条", m.module_count) } else { String::new() },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        l.push(ail_core::tf!("## 内存： {}{}", hw_gb(m.total_bytes as f64), if meta.is_empty() { String::new() } else { format!(" · {meta}") }));
        for mm in &m.modules {
            let t = [
                mm.manufacturer.clone(),
                mm.kind.clone(),
                if mm.capacity_bytes > 0 { hw_gb(mm.capacity_bytes as f64) } else { String::new() },
                if mm.speed_mt_s > 0 { format!("{} MT/s", mm.speed_mt_s) } else { String::new() },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            if !t.is_empty() {
                l.push(format!("        {t}"));
            }
        }
    }
    for (i, mo) in d.monitors.iter().enumerate() {
        let parts = [
            mo.resolution.clone(),
            if mo.refresh_rate > 0 { format!("{} Hz", mo.refresh_rate) } else { String::new() },
            if mo.size_inch > 0.0 { ail_core::tf!("{:.1} 英寸", mo.size_inch) } else { String::new() },
            if mo.year > 0 { ail_core::tf!("{} 年第 {} 周", mo.year, if mo.week > 0 { mo.week.to_string() } else { "—".into() }) } else { String::new() },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        l.push(ail_core::tf!(
            "## 显示器{}： {}{}",
            if d.monitors.len() > 1 { format!(" {}", i + 1) } else { String::new() },
            if mo.name.is_empty() { ail_core::i18n::tr("显示器").into() } else { mo.name.clone() },
            if parts.is_empty() { String::new() } else { format!(" · {parts}") }
        ));
    }
    if !d.disks.is_empty() {
        l.push(ail_core::i18n::tr("## 存储设备：").into());
        for dk in &d.disks {
            let bits = [
                if dk.drive_letter.is_empty() { String::new() } else { format!("{}:", dk.drive_letter) },
                dk.model.clone(),
                if dk.size_gb > 0 { format!("{} GB", dk.size_gb) } else { String::new() },
                dk.media.clone(),
                dk.bus.clone(),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            if !bits.is_empty() {
                l.push(format!("        {bits}"));
            }
        }
    }
    format!("{}\n", l.join("\n").trim())
}

pub fn render(v: &View) -> AnyElement {
    let pal = *v.pal;
    let entity = v.entity.clone();
    let d = v.hw;
    let sub = if let Some(d) = d {
        ail_core::tf!(
            "采集于 {} · 静态硬件配置 · 来自 WMI / NVML / nvidia-smi",
            pages::fmt_clock_ms(d.collected_at as f64)
        )
    } else if v.hw_loading {
        ail_core::i18n::tr("正在采集硬件信息…").to_string()
    } else if !v.hw_error.is_empty() {
        v.hw_error.to_string()
    } else {
        ail_core::i18n::tr("尚未采集").to_string()
    };
    let e_ref = entity.clone();
    let refresh_btn: AnyElement = if v.hw_loading {
        widgets::btn(&pal, BtnKind::Outlined, Some("refresh"), ail_core::i18n::tr("正在采集…"), false, false, move |_, _, _| {})
            .into_any_element()
    } else {
        widgets::btn(&pal, BtnKind::Outlined, Some("refresh"), ail_core::i18n::tr("重新采集"), false, true, move |_, _, cx| {
            e_ref.update(cx, |root, cx| root.refresh_hardware(cx)).ok();
        })
        .into_any_element()
    };

    let mut page = div()
        .id("main-scroll")
        .overflow_y_scroll()
        .size_full()
        .px(px(24.0))
        .pt(px(22.0))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .child(pages::page_head(&pal, ail_core::i18n::tr("硬件信息"), sub, vec![refresh_btn]));

    if d.is_none() {
        let (icon, title, desc, err) = if v.hw_loading {
            ("refresh", ail_core::i18n::tr("正在读取硬件信息…").to_string(), ail_core::i18n::tr("WMI、显卡驱动与显示器 EDID 查询通常需要 1 秒左右").to_string(), false)
        } else if !v.hw_error.is_empty() {
            ("warn", ail_core::i18n::tr("采集失败").to_string(), v.hw_error.to_string(), true)
        } else {
            ("refresh", ail_core::i18n::tr("准备采集硬件信息…").to_string(), String::new(), false)
        };
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .min_w(px(0.0))
            .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(title));
        if !desc.is_empty() {
            col = col.child(div().text_size(px(12.0)).text_color(pal.on_surface_dim).child(desc));
        }
        return page
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(20.0))
                    .py(px(26.0))
                    .radius(tokens::R_M)
                    .bg(pal.surface_1)
                    .border_1()
                    .border_color(pal.outline_var)
                    .child(icons::icon(icon, 20.0, if err { pal.err } else { pal.on_surface_dim }))
                    .child(col),
            )
            .into_any_element();
    }

    let d = d.unwrap();

    // ---- 概要一览
    let e_copy = entity.clone();
    let copy_btn = widgets::btn(&pal, BtnKind::Outlined, Some("copy"), ail_core::i18n::tr("复制概要"), true, true, move |_, _, cx| {
        e_copy.update(cx, |root, cx| root.copy_hw_summary(cx)).ok();
    });
    let mut summary = div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(18.0))
        .py(px(16.0))
        .mb(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(icons::icon("doc", 16.0, pal.p))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.on_surface_var)
                                .child(ail_core::i18n::tr("概要一览")),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(pal.on_surface_dim)
                                .child(ail_core::i18n::tr("整机配置速览，可一键复制发给别人或留档")),
                        ),
                )
                .child(copy_btn),
        );
    // 简洁单列摘要：一行一个分类，左标签右参数，细分割线，不再分块
    let items = summary_ui(&pal, d);
    let mut list = div().w_full().flex().flex_col().mt(px(8.0));
    let total = items.len();
    for (idx, it) in items.into_iter().enumerate() {
        // 右侧 main + sub 共用一个纵向列
        let right_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.on_surface)
                    .line_height(px(18.0))
                    .child(it.main.clone()),
            );
        let mut right_col = right_col;
        if !it.sub.is_empty() {
            right_col = right_col.child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_var)
                    .line_height(px(17.0))
                    .child(it.sub.join(" · ")),
            );
        }
        let mut line_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(14.0))
            .py(px(8.5))
            .child(
                div()
                    .w(px(112.0))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .pt(px(1.0))
                    .child(icons::icon(it.icon, 15.0, pal.p))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.on_surface_var)
                            .child(it.label),
                    ),
            )
            .child(right_col);
        if idx + 1 < total {
            line_row = line_row.border_b_1().border_color(tokens::mix(pal.outline_var, tokens::transparent(), 55.0));
        }
        list = list.child(line_row);
    }
    summary = summary.child(list);
    page = page.child(div().w_full().flex_none().child(summary));

    // ---- 详细卡片
    let mut cards: Vec<AnyElement> = Vec::new();

    // 系统
    let sys = d.system.clone().unwrap_or_default();
    let sys_title = [sys.name.as_str(), sys.edition.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let sys_sub = [
        sys.architecture.clone(),
        if !sys.build.is_empty() {
            if sys.display_version.is_empty() {
                ail_core::tf!("版本 {}", sys.build)
            } else {
                ail_core::tf!("版本 {}（{}）", sys.build, sys.display_version)
            }
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let mut sys_body = vec![hero(&pal, if sys_title.is_empty() { ail_core::i18n::tr("系统") } else { &sys_title }, sys_sub)];
    let total_mem = d
        .memory
        .as_ref()
        .map(|m| m.total_bytes)
        .filter(|b| *b > 0)
        .unwrap_or(sys.total_memory_bytes);
    if let Some(r) = rows_block(
        &pal,
        vec![
            (ail_core::i18n::tr("设备"), [sys.manufacturer.clone(), sys.model.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")),
            (ail_core::i18n::tr("计算机名"), d.computer_name.clone()),
            (ail_core::i18n::tr("安装内存"), if total_mem > 0 { hw_gb(total_mem as f64) } else { String::new() }),
        ],
    ) {
        sys_body.push(r);
    }
    cards.push(hw_card(&pal, "windows", ail_core::i18n::tr("系统"), None, false, sys_body));

    // 处理器
    if let Some(c) = d.cpu.as_ref() {
        let chips: Vec<AnyElement> = [
            if c.cores > 0 || c.threads > 0 { ail_core::tf!("{} 核 {} 线程", c.cores, c.threads) } else { String::new() },
            c.process.clone().unwrap_or_default(),
            c.architecture.clone().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|s| chip(&pal, &s))
        .collect();
        let mut body = vec![hero(&pal, if c.name.is_empty() { ail_core::i18n::tr("未知处理器") } else { &c.name }, c.manufacturer.clone())];
        if !chips.is_empty() {
            body.push(div().flex().flex_row().flex_wrap().gap(px(6.0)).mt(px(6.0)).children(chips).into_any_element());
        }
        if let Some(sp) = specs_grid(
            &pal,
            vec![
                (ail_core::i18n::tr("最高频率"), if c.max_clock_mhz > 0 { format!("{:.2} GHz", c.max_clock_mhz as f64 / 1000.0) } else { String::new() }),
                (ail_core::i18n::tr("L3 缓存"), if c.l3_cache_kb > 0 { format!("{} MB", (c.l3_cache_kb as f64 / 1024.0).round() as i64) } else { String::new() }),
                (ail_core::i18n::tr("核心代号"), c.codename.clone().unwrap_or_default()),
                (ail_core::i18n::tr("插槽"), c.socket.clone()),
            ],
            false,
        ) {
            body.push(sp);
        }
        cards.push(hw_card(&pal, "chip", ail_core::i18n::tr("处理器"), None, false, body));
    }

    // 显卡（跨两列）
    if let Some(g) = d.gpu.as_ref() {
        let gsub = [g.partner.clone(), g.chip.clone(), g.architecture.clone()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let vram = if let Some(mg) = g.memory_gb {
            format!("{mg} GB{}", if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) })
        } else if g.memory_total_bytes > 0 {
            format!("{}{}", hw_gb(g.memory_total_bytes as f64), if g.memory_type.is_empty() { String::new() } else { format!(" {}", g.memory_type) })
        } else {
            String::new()
        };
        let mut body = vec![hero(&pal, if g.name.is_empty() { ail_core::i18n::tr("未知显卡") } else { &g.name }, gsub)];
        if let Some(sp) = specs_grid(
            &pal,
            vec![
                (ail_core::i18n::tr("流处理器"), g.cores.map(|c| thousands(c as i64)).unwrap_or_default()),
                (ail_core::i18n::tr("显存"), vram),
                (ail_core::i18n::tr("位宽"), g.bus_width.map(|w| format!("{w}-bit")).unwrap_or_default()),
                (ail_core::i18n::tr("功耗上限"), g.power_limit_w.map(|w| format!("{w:.0} W")).unwrap_or_default()),
                (ail_core::i18n::tr("驱动版本"), g.driver_version.clone()),
                ("VBIOS", g.vbios.clone()),
                ("PCIe", g.pcie_gen.map(|pg| format!("{pg}.0 × {}", g.pcie_width.unwrap_or(0))).unwrap_or_default()),
                (ail_core::i18n::tr("计算能力"), g.compute_cap.clone()),
            ],
            true,
        ) {
            body.push(sp);
        }
        cards.push(hw_card(&pal, "gpu", ail_core::i18n::tr("显卡"), None, true, body));
    }

    // 内存（跨两列）
    if let Some(m) = d.memory.as_ref().filter(|m| m.total_bytes > 0) {
        let mem_sub = [
            m.channel.clone(),
            m.generation.clone(),
            if m.speed_mt_s > 0 { format!("{} MT/s", m.speed_mt_s) } else { String::new() },
            if m.module_count > 0 { ail_core::tf!("{} 条", m.module_count) } else { String::new() },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let mut body = vec![hero(&pal, &hw_gb(m.total_bytes as f64), mem_sub)];
        if !m.modules.is_empty() {
            let mut grid = div().w_full().grid().grid_cols(2).gap(px(10.0));
            for mm in &m.modules {
                grid = grid.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .px(px(12.0))
                        .py(px(11.0))
                        .radius(tokens::R_S)
                        .bg(pal.surface_2)
                        .border_1()
                        .border_color(pal.outline_var)
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.on_surface)
                                        .truncate()
                                        .child(if mm.manufacturer.is_empty() { ail_core::i18n::tr("未知厂商").into() } else { mm.manufacturer.clone() }),
                                )
                                .child(chip(&pal, &hw_gb(mm.capacity_bytes as f64))),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.on_surface_var)
                                .child(
                                    [mm.kind.clone(), if mm.speed_mt_s > 0 { format!("{} MT/s", mm.speed_mt_s) } else { String::new() }]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                ),
                        )
                        .child(
                            div()
                                .font_family(tokens::MONO)
                                .text_size(px(10.5))
                                .text_color(pal.on_surface_dim)
                                .truncate()
                                .child(if mm.part_number.is_empty() { "—".into() } else { mm.part_number.clone() }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(pal.on_surface_dim)
                                .child(mm.slot.clone()),
                        ),
                );
            }
            body.push(grid.into_any_element());
        }
        cards.push(hw_card(&pal, "memory", ail_core::i18n::tr("内存"), Some(m.channel.clone()), true, body));
    }

    // 主板
    if let Some(b) = d.board.as_ref().filter(|b| !b.product.is_empty() || !b.manufacturer.is_empty()) {
        let mut body: Vec<AnyElement> = vec![hero(&pal, format!("{} {}", b.manufacturer, b.product).trim(), String::new())];
        if !b.chipset.is_empty() {
            body.push(div().flex().flex_row().gap(px(6.0)).child(chip(&pal, &b.chipset)).into_any_element());
        }
        if let Some(r) = rows_block(
            &pal,
            vec![
                (ail_core::i18n::tr("BIOS 版本"), [b.bios_version.clone(), b.bios_date.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")),
                (ail_core::i18n::tr("BIOS 厂商"), b.bios_vendor.clone()),
                (ail_core::i18n::tr("主板版本"), if b.version.is_empty() || b.version == "x.x" { String::new() } else { b.version.clone() }),
            ],
        ) {
            body.push(r);
        }
        cards.push(hw_card(&pal, "board", ail_core::i18n::tr("主板"), None, false, body));
    }

    // 显示器
    if !d.monitors.is_empty() {
        let mut body: Vec<AnyElement> = Vec::new();
        for (i, mo) in d.monitors.iter().enumerate() {
            let msub = [
                if mo.size_inch > 0.0 { ail_core::tf!("{:.1} 英寸", mo.size_inch) } else { String::new() },
                mo.resolution.clone(),
                if mo.refresh_rate > 0 { format!("{} Hz", mo.refresh_rate) } else { String::new() },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            let msub = if mo.manufacturer_code.is_empty() {
                msub
            } else if msub.is_empty() {
                ail_core::tf!("厂商代码 {}", mo.manufacturer_code)
            } else {
                ail_core::tf!("{msub} · 厂商代码 {}", mo.manufacturer_code)
            };
            let mut mon = div().flex().flex_col().gap(px(12.0));
            if i > 0 {
                mon = mon.border_t_1().border_color(pal.outline_var).pt(px(14.0)).mt(px(2.0));
            }
            mon = mon.child(hero(&pal, if mo.name.is_empty() { ail_core::i18n::tr("显示器") } else { &mo.name }, msub));
            if let Some(sp) = specs_grid(
                &pal,
                vec![
                    (ail_core::i18n::tr("分辨率"), mo.resolution.clone()),
                    (ail_core::i18n::tr("刷新率"), if mo.refresh_rate > 0 { format!("{} Hz", mo.refresh_rate) } else { String::new() }),
                    (
                        ail_core::i18n::tr("屏幕尺寸"),
                        if mo.size_inch > 0.0 {
                            ail_core::tf!("{:.1} 英寸（{} × {} cm）", mo.size_inch, mo.width_cm, mo.height_cm)
                        } else {
                            String::new()
                        },
                    ),
                    (
                        ail_core::i18n::tr("生产日期"),
                        if mo.year > 0 {
                            ail_core::tf!("{} 年第 {} 周", mo.year, if mo.week > 0 { mo.week.to_string() } else { "—".into() })
                        } else {
                            String::new()
                        },
                    ),
                ],
                false,
            ) {
                mon = mon.child(sp);
            }
            body.push(mon.into_any_element());
        }
        cards.push(hw_card(
            &pal,
            "monitor",
            ail_core::i18n::tr("显示器"),
            if d.monitors.len() > 1 { Some(ail_core::tf!("{} 台", d.monitors.len())) } else { None },
            false,
            body,
        ));
    }

    // 存储设备（跨两列）
    if !d.disks.is_empty() {
        let mut grid = div().w_full().grid().grid_cols(3).gap(px(10.0));
        for dk in &d.disks {
            let mut chips_row = div().flex().flex_row().flex_wrap().gap(px(4.0));
            if !dk.drive_letter.is_empty() {
                chips_row = chips_row.child(chip(&pal, &format!("{}:", dk.drive_letter)));
            }
            if !dk.media.is_empty() {
                chips_row = chips_row.child(chip(&pal, &dk.media));
            }
            if !dk.bus.is_empty() {
                chips_row = chips_row.child(chip(&pal, &dk.bus));
            }
            let meta = [
                if dk.firmware.is_empty() { String::new() } else { ail_core::tf!("固件 {}", dk.firmware) },
                if dk.serial.is_empty() { String::new() } else { ail_core::tf!("序列号 {}", dk.serial) },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .px(px(13.0))
                .py(px(12.0))
                .radius(tokens::R_S)
                .bg(pal.surface_2)
                .border_1()
                .border_color(pal.outline_var)
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.0))
                        .min_w(px(0.0))
                        .child(div().flex_none().mt(px(1.0)).child(icons::icon("disk", 17.0, pal.p)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.on_surface)
                                        .line_height(px(17.0))
                                        .child(if dk.model.is_empty() { ail_core::i18n::tr("磁盘").into() } else { dk.model.clone() }),
                                )
                                .child(chips_row),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(22.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(px(24.0))
                                .text_color(pal.on_surface)
                                .child(format!("{} GB", dk.size_gb)),
                        )
                        .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("实际容量"))),
                );
            if !meta.is_empty() {
                card = card.child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(10.0))
                        .text_color(pal.on_surface_dim)
                        .truncate()
                        .child(meta),
                );
            }
            grid = grid.child(card);
        }
        cards.push(hw_card(
            &pal,
            "disk",
            ail_core::i18n::tr("存储设备"),
            Some(ail_core::tf!("{} 块", d.disks.len())),
            true,
            vec![grid.into_any_element()],
        ));
    }

    if cards.is_empty() {
        page = page.child(div().w_full().flex_none().child(
            div()
                .w_full()
                .py(px(20.0))
                .text_size(px(12.5))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("没有采集到硬件信息")),
        ));
    } else {
        let mut grid = div().w_full().flex_none().grid().grid_cols(2).gap(px(16.0));
        for c in cards {
            grid = grid.child(c);
        }
        page = page.child(div().w_full().flex_none().child(grid));
    }
    let _ = Hsla::default;
    page.into_any_element()
}