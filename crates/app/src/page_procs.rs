//! 进程页（对应 `renderProcView` / `updateProcView` / `renderProcTable`）。

use ail_core::monitor::ProcSnap;
use ail_core::runner::SvcState;
use arc_gpui::gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};

use crate::icons;
use crate::pages::{self, View};
use crate::tokens::{self, RadiusExt};

pub const PCOLS: [(&str, &str); 9] = [
    ("name", "进程"),
    ("cpu", "CPU"),
    ("mem", "内存"),
    ("gpuMem", "显存"),
    ("gpuShared", "共享显存"),
    ("gpu3d", "3D"),
    ("netDown", "下载"),
    ("netUp", "上传"),
    ("disk", "磁盘"),
];

fn val_of(k: &str, p: &ProcSnap) -> f64 {
    match k {
        "cpu" => p.cpu,
        "mem" => p.mem as f64,
        "gpuMem" => p.gpu_mem as f64,
        "gpuShared" => p.gpu_shared as f64,
        "gpu3d" => p.gpu_3d,
        "netDown" => p.net_down,
        "netUp" => p.net_up,
        "disk" => p.disk,
        _ => 0.0,
    }
}

fn proc_icon_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<std::path::PathBuf>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<std::path::PathBuf>>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 进程 exe 图标（从 exe 提取 32×32 图标并缓存为临时 PNG，失败回退首字母色块）。
fn proc_glyph(p: &ProcSnap, base_color: Hsla, first: String) -> AnyElement {
    use std::io::Write;
    let mut found: Option<Option<std::path::PathBuf>> = None;
    if !p.exe.trim().is_empty() {
        if let Ok(mut map) = proc_icon_cache().lock() {
            if let Some(v) = map.get(&p.exe) {
                found = Some(v.clone());
            } else if map.len() < 200 {
                let dir = std::env::temp_dir().join("ailauncher-proc-icons");
                let _ = std::fs::create_dir_all(&dir);
                let mut h: u64 = 0xcbf29ce484222325;
                for b in p.exe.to_lowercase().as_bytes() {
                    h ^= *b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                let out = dir.join(format!("{h:016x}.png"));
                let res: Option<std::path::PathBuf> = if out.is_file() {
                    Some(out)
                } else {
                    ail_core::winutil::extract_icon_rgba(&p.exe).and_then(|rgba| {
                        let mut buf = std::io::Cursor::new(Vec::new());
                        rgba.write_to(&mut buf, image::ImageFormat::Png).ok()?;
                        std::fs::write(&out, buf.into_inner()).ok()?;
                        Some(out)
                    })
                };
                map.insert(p.exe.clone(), res.clone());
                found = Some(res);
            }
        }
    }
    if let Some(Some(path)) = found {
        return div()
            .w(px(20.0))
            .h(px(20.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(arc_gpui::gpui_kit::img(path).w(px(18.0)).h(px(18.0)))
            .into_any_element();
    }
    div()
        .w(px(20.0))
        .h(px(20.0))
        .flex_none()
        .radius(4.0)
        .bg(base_color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(tokens::c(0xFFFFFF))
        .child(first)
        .into_any_element()
}

fn cell_txt(k: &str, p: &ProcSnap) -> String {
    match k {
        "cpu" => {
            if p.cpu > 0.0 {
                format!("{:.1}%", p.cpu)
            } else {
                "—".into()
            }
        }
        "mem" => {
            if p.mem > 0 {
                pages::fmt_bytes(p.mem as f64)
            } else {
                "—".into()
            }
        }
        "gpuMem" => {
            if p.gpu_mem > 0 {
                pages::fmt_bytes(p.gpu_mem as f64)
            } else {
                "—".into()
            }
        }
        "gpuShared" => {
            if p.gpu_shared > 0 {
                pages::fmt_bytes(p.gpu_shared as f64)
            } else {
                "—".into()
            }
        }
        "gpu3d" => {
            if p.gpu_3d > 0.0 {
                format!("{:.1}%", p.gpu_3d)
            } else {
                "—".into()
            }
        }
        "netDown" | "netUp" | "disk" => {
            let v = val_of(k, p);
            if v > 0.0 {
                pages::fmt_rate(v)
            } else {
                "—".into()
            }
        }
        _ => String::new(),
    }
}

pub fn render(v: &View) -> AnyElement {
    let pal = *v.pal;
    let s = v.snap;
    let entity = v.entity.clone();
    let _ = SvcState::Stopped;

    let sub = if s.ts > 0.0 {
        ail_core::tf!(
            "采样于 {} · 每 2 秒刷新 · 进程 {} 个 · 点击表头排序",
            pages::fmt_clock_ms(s.ts),
            s.procs.len()
        )
    } else {
        ail_core::i18n::tr("等待采样…").to_string()
    };

    // 表头：name 列固定宽，其余 8 列等分
    let mut head = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .bg(pal.surface_2)
        .radius_top(tokens::R_M - 1.0)
        .py(px(10.0));
    for (key, label) in PCOLS.iter() {
        let active = v.proc_sort == *key && *key != "name";
        let active_name = v.proc_sort == "name" && *key == "name";
        let on = active || active_name;
        let color = if on { pal.p } else { pal.on_surface_dim };
        let e = entity.clone();
        let k = key.to_string();
        let is_name = *key == "name";
        let mut btn = div()
            .id(SharedString::from(format!("phead-{key}")))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color)
            .whitespace_nowrap()
            .px(px(10.0))
            .hover(move |st| st.text_color(pal.on_surface))
            .on_click(move |_ev, _w, cx| {
                e.update(cx, |root, cx| root.sort_procs(&k)).ok();
                cx.refresh_windows();
            });
        if is_name {
            btn = btn.w(px(230.0)).flex_none();
        } else {
            btn = btn.flex_1().min_w(px(0.0)).justify_end();
        }
        btn = btn.child(div().child(label.to_string()));
        if on {
            let ic = if v.proc_dir < 0 { "arrowdown" } else { "arrowup" };
            btn = btn.child(icons::icon(ic, 12.0, pal.p));
        }
        head = head.child(btn);
    }

    // 数据行：排序 + 过滤（搜索进程名 / PID / 服务 ID）+ 渲染
    let q = v.proc_query.trim().to_lowercase();
    let mut list: Vec<&ProcSnap> = s
        .procs
        .iter()
        .filter(|p| {
            if q.is_empty() {
                return true;
            }
            p.name.to_lowercase().contains(&q)
                || p.pid.to_string().contains(&q)
                || p.svc.as_deref().map(|x| x.to_lowercase().contains(&q)).unwrap_or(false)
        })
        .collect();
    let matched = list.len();
    let col = v.proc_sort;
    let dir = if v.proc_dir == 0 { -1 } else { v.proc_dir };
    if col == "name" {
        list.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.pid.cmp(&b.pid))
        });
        if dir < 0 {
            list.reverse();
        }
    } else {
        list.sort_by(|a, b| {
            let d = (val_of(col, a) - val_of(col, b)) * dir as f64;
            if d.abs() > f64::EPSILON {
                d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
            } else {
                b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal)
            }
        });
    }

    let mut body = div().flex().flex_col();
    for p in list {
        let base_color: Hsla = if let Some(svc) = p.svc.as_ref() {
            v.defs
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(svc))
                .map(|d| v.accent(d))
                .unwrap_or(pal.p)
        } else {
            tokens::c(0x6750A4)
        };
        let first = p
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".into());
        let e = entity.clone();
        let pid = p.pid;
        let name = p.name.clone();
        let mut row = div()
            .id(SharedString::from(format!("prow-{}", p.pid)))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .border_b_1()
            .border_color(pal.outline_var)
            .text_size(px(12.0))
            .hover(move |st| st.bg(pal.surface_2))
            .on_mouse_down(MouseButton::Right, move |ev, _w, cx| {
                e.update(cx, |root, cx| root.open_proc_ctx(pid, &name, ev.position, cx))
                    .ok();
            })
            .child(
                div()
                    .w(px(230.0))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .min_w(px(0.0))
                    .child(proc_glyph(p, base_color, first))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.on_surface)
                            .child(if p.name.is_empty() { "?".to_string() } else { p.name.clone() }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(tokens::MONO)
                            .text_size(px(10.5))
                            .text_color(pal.on_surface_dim)
                            .child(format!("#{}", p.pid)),
                    ),
            );
        for (key, _) in PCOLS.iter().skip(1) {
            row = row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .justify_end()
                    .px(px(10.0))
                    .py(px(7.0))
                    .font_family(tokens::MONO)
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_var)
                    .whitespace_nowrap()
                    .child(cell_txt(key, p)),
            );
        }
        body = body.child(row);
    }
    let empty_text = if s.procs.is_empty() {
        Some(if s.ts > 0.0 { ail_core::i18n::tr("没有进程数据").to_string() } else { ail_core::i18n::tr("等待第一次采样…").to_string() })
    } else if matched == 0 {
        Some(ail_core::tf!("没有匹配「{}」的进程", v.proc_query.trim()))
    } else {
        None
    };
    if let Some(txt) = empty_text {
        body = body.child(
            div()
                .w_full()
                .py(px(18.0))
                .flex()
                .justify_center()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(txt),
        );
    }

    // 搜索栏（全量进程列表可按进程名 / PID / 服务过滤）
    let mut search_row = div().w_full().flex().items_center().gap(px(8.0)).mb(px(10.0));
    if let Some(ent) = v.proc_search.as_ref() {
        search_row = search_row
            .child(div().flex_none().child(icons::icon("search", 16.0, pal.on_surface_dim)))
            .child(div().flex_1().min_w(px(0.0)).child(crate::ui_form::render_input(&pal, ent, false, 36.0, true)))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(pal.on_surface_dim)
                    .child(if q.is_empty() {
                        ail_core::tf!("共 {} 个进程", s.procs.len())
                    } else {
                        ail_core::tf!("匹配 {} / {} 个进程", matched, s.procs.len())
                    }),
            );
    } else {
        search_row = search_row.child(
            div()
                .text_size(px(11.5))
                .text_color(pal.on_surface_dim)
                .child(ail_core::tf!("共 {} 个进程", s.procs.len())),
        );
    }

        div()
            .size_full()
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .child(pages::page_head(&pal, ail_core::i18n::tr("进程"), sub, Vec::new()))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(10.0))
                    .mb(px(10.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.on_surface)
                            .child(ail_core::i18n::tr("进程占用")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.on_surface_dim)
                            .child(ail_core::i18n::tr("表头固定吸顶 · 行区独立滚动 · 点击表头切换排序 · 右键可定位/结束")),
                    ),
            )
            .child(search_row)
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .radius(tokens::R_M)
                    .bg(pal.surface_1)
                    .border_1()
                    .border_color(pal.outline_var)
                    .p(px(1.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .flex_none()
                            .radius_top(tokens::R_M - 1.0)
                            .overflow_hidden()
                            .child(head),
                    )
                    .child(
                        div()
                            .id("proc-body-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .radius_bottom(tokens::R_M - 1.0)
                            .overflow_y_scroll()
                            .child(div().w_full().flex_none().child(body)),
                    ),
            )
        .into_any_element()
}