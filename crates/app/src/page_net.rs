//! 网络与磁盘页（对应 `renderNetView` / `updateNetView` / `renderDiskTiles`）。

use ail_core::runner::SvcState;
use arc_gpui::gpui_kit::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::icons;
use crate::pages::{self, View};
use crate::tokens::{self, RadiusExt};
use crate::widgets::{self, FlexBar, SparkFmt};

pub fn render(v: &View) -> AnyElement {
    let pal = *v.pal;
    let s = v.snap;
    let sub = if s.ts > 0.0 {
        ail_core::tf!(
            "采样于 {} · 每 2 秒刷新 · 曲线最近约 2 分钟",
            pages::fmt_clock_ms(s.ts)
        )
    } else {
        ail_core::i18n::tr("等待采样…").to_string()
    };

    let _ = SvcState::Stopped;

    let up_tile = net_tile(
        &pal,
        "up",
        "arrowup",
        ail_core::i18n::tr("上传"),
        pal.ok,
        pages::fmt_rate(s.net_up),
        &v.hist.up,
        ail_core::tf!("累计上传 {} · 最近约 2 分钟", pages::fmt_bytes(s.net_up_total)),
    );
    let down_tile = net_tile(
        &pal,
        "down",
        "arrowdown",
        ail_core::i18n::tr("下载"),
        pal.net_down,
        pages::fmt_rate(s.net_down),
        &v.hist.down,
        ail_core::tf!("累计下载 {} · 最近约 2 分钟", pages::fmt_bytes(s.net_down_total)),
    );

    let mut disks = div().w_full().flex_none().grid().grid_cols(2).gap(px(16.0)).items_start();
    if s.disks.is_empty() {
        disks = disks.child(
            div()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("没有磁盘信息")),
        );
    }
    for d in &s.disks {
        let active = d.active.clamp(0.0, 100.0);
        let total = d.total as f64;
        let free = d.free as f64;
        let used = (total - free).max(0.0);
        let cap_pct = if total > 0.0 {
            (used / total * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let temp_hot = d.temp.map(|t| t >= 60.0).unwrap_or(false);
        let temp_txt = match d.temp {
            Some(t) => format!("{t:.0}°C"),
            None => "—°C".into(),
        };
        let temp_pill = widgets::pill(
            &pal,
            temp_txt,
            if temp_hot { pal.err } else { pal.on_surface_var },
            if temp_hot {
                tokens::mix(pal.err, tokens::transparent(), 20.0)
            } else {
                pal.surface_3
            },
            12.0,
        );
        let hist = v
            .hist
            .disk
            .get(&d.name)
            .cloned()
            .unwrap_or_else(|| std::collections::VecDeque::from(vec![active]));

        let mut head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .whitespace_nowrap()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.on_surface)
                    .child(icons::icon("folder", 14.0, pal.p))
                    .child(if d.name.is_empty() { ail_core::i18n::tr("磁盘").to_string() } else { d.name.clone() }),
            );
        if let Some(media) = d.media.as_ref().filter(|m| !m.is_empty()) {
            head = head.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(1.0))
                    .radius(999.0)
                    .bg(pal.surface_3)
                    .text_color(pal.on_surface_var)
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .child(media.clone()),
            );
        }
        let model = d.model.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| ail_core::i18n::tr("磁盘设备").into());
        head = head
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .child(model),
            )
            .child(temp_pill);

        let tile = div()
            .flex()
            .flex_col()
            .gap(px(11.0))
            .px(px(16.0))
            .pt(px(14.0))
            .pb(px(12.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .min_w(px(0.0))
            .child(head)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_end()
                            .child(
                                div()
                                    .text_size(px(30.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_height(px(30.0))
                                    .text_color(pal.on_surface)
                                    .child(format!("{active:.0}%")),
                            )
                            .child(
                                div()
                                    .ml(px(6.0))
                                    .text_size(px(11.5))
                                    .text_color(pal.on_surface_dim)
                                    .child(ail_core::i18n::tr("活动时间")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(4.0))
                            .font_family(tokens::MONO)
                            .text_size(px(11.0))
                            .text_color(pal.on_surface_dim)
                            .whitespace_nowrap()
                            .child(ail_core::i18n::tr("读"))
                            .child(
                                div()
                                    .text_color(pal.on_surface_var)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(pages::fmt_rate(d.read)),
                            )
                            .child(ail_core::i18n::tr("· 写"))
                            .child(
                                div()
                                    .text_color(pal.on_surface_var)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(pages::fmt_rate(d.write)),
                            ),
                    ),
            )
            .child(widgets::spark(&hist, pal.p, 100.0, SparkFmt::Pct, &pal))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(FlexBar::render(
                                pal.surface_3,
                                cap_pct,
                                if cap_pct >= 90.0 { pal.err } else { tokens::c(0x6E7BD9) },
                                5.0,
                                99.0,
                            )),
                    )
                    .child(
                        div()
                            .font_family(tokens::MONO)
                            .text_size(px(10.5))
                            .text_color(pal.on_surface_var)
                            .whitespace_nowrap()
                            .child(if total > 0.0 {
                                format!(
                                    "{} / {} · {:.0}%",
                                    pages::fmt_bytes(used),
                                    pages::fmt_bytes(total),
                                    cap_pct
                                )
                            } else {
                                ail_core::i18n::tr("容量未知").into()
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .gap(px(8.0))
                    .font_family(tokens::MONO)
                    .text_size(px(10.5))
                    .text_color(pal.on_surface_dim)
                    .child(if total > 0.0 {
                        ail_core::tf!("可用 {}", pages::fmt_bytes(free))
                    } else {
                        ail_core::i18n::tr("未挂载盘符").into()
                    }),
            );
        disks = disks.child(tile);
    }

    div()
        .id("main-scroll")
        .overflow_y_scroll()
        .size_full()
        .px(px(24.0))
        .pt(px(22.0))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .child(pages::page_head(&pal, ail_core::i18n::tr("网络与磁盘"), sub, Vec::new()))
        .child(pages::sec_head(
            &pal,
            ail_core::i18n::tr("网络"),
            ail_core::i18n::tr("上传与下载分开统计 · 实时速率 + 近 2 分钟曲线（纵轴自动量程）"),
        ))
        .child(
            div()
                .w_full()
                .flex_none()
                .grid()
                .grid_cols(2)
                .gap(px(16.0))
                .child(up_tile)
                .child(down_tile),
        )
        .child(pages::sec_head(
            &pal,
            ail_core::i18n::tr("磁盘"),
            ail_core::i18n::tr("活动时间 = 磁盘繁忙占比（参考任务管理器） · 每个物理磁盘独立磁贴，含活动时间曲线、读写、温度、容量"),
        ))
        .child(disks)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn net_tile(
    pal: &tokens::Palette,
    _key: &'static str,
    icon: &'static str,
    title: &'static str,
    color: arc_gpui::gpui_kit::Hsla,
    rate: String,
    hist: &std::collections::VecDeque<f64>,
    meta: String,
) -> impl IntoElement {
    let pal = *pal;
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(16.0))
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
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .mb(px(2.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .child(icons::icon(icon, 15.0, color))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(pal.on_surface_dim)
                        .child(ail_core::i18n::tr("实时速率")),
                ),
        )
        .child(
            div()
                .font_family(tokens::MONO)
                .text_size(px(28.0))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(32.0))
                .mt(px(4.0))
                .mb(px(2.0))
                .text_color(color)
                .whitespace_nowrap()
                .child(rate),
        )
        .child(widgets::spark(hist, color, 0.0, SparkFmt::Rate, &pal))
        .child(
            div()
                .mt(px(2.0))
                .text_size(px(11.5))
                .text_color(pal.on_surface_dim)
                .child(meta),
        )
}