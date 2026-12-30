//! v2.0.0「远程控制」页：在 AILancher 里开启手机远程、展示配对链接与二维码、
//! 实时查看全部内网地址、画面参数与运行状态。宿主与配对都在 PC 侧 AILancher 本体完成；画面分辨率/帧率由手机侧设置。

use arc_gpui::gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};

use crate::icons;
use crate::pages;
use crate::shell::{Root, ToastLevel};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets::{self, BtnKind};

fn mono_wrap(text: &str, size: f32, color: Hsla, chunk: usize) -> AnyElement {
    let mut row = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .font_family(tokens::MONO)
        .text_size(px(size))
        .text_color(color);
    let chars: Vec<char> = text.chars().collect();
    for part in chars.chunks(chunk.max(1)) {
        let s: String = part.iter().collect();
        row = row.child(div().child(s));
    }
    row.into_any_element()
}

fn card(pal: &Palette) -> arc_gpui::gpui_kit::Div {
    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .px(px(18.0))
        .py(px(16.0))
        .mb(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
}

fn card_title(pal: &Palette, icon: &'static str, title: &str, badges: Vec<AnyElement>) -> AnyElement {
    let mut left = div()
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
                .text_color(pal.on_surface)
                .child(title.to_string()),
        );
    for b in badges {
        left = left.child(b);
    }
    left.into_any_element()
}

fn kv_row(pal: &Palette, k: &str, v: String, v_color: Hsla) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(k.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .justify_end()
                .text_size(px(12.5))
                .font_family(tokens::MONO)
                .text_color(v_color)
                .child(v),
        )
        .into_any_element()
}

fn fmt_duration(ms: u64) -> String {
    let secs = ms / 1000;
    let m = secs / 60;
    let s = secs % 60;
    if m > 0 {
        format!("{m} 分 {s:02} 秒")
    } else {
        format!("{s} 秒")
    }
}

pub fn render(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    _window: &mut Window,
    _cx: &mut Context<Root>,
) -> AnyElement {
    let pal = *pal;
    let owner = owner.clone();
    let s = root.remote_snap.clone();

    let sub = if s.running {
        ail_core::tf!(
            "服务运行中 · 监听 0.0.0.0:{} · 端到端加密（P-256 ECDH + AES-256-GCM）",
            s.port
        )
    } else if !s.start_error.is_empty() {
        ail_core::tf!("启动失败：{}", s.start_error)
    } else {
        ail_core::i18n::tr("未开启 · 打开后展示配对链接和二维码，用 AILancher 安卓 App 扫码或粘贴链接").to_string()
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
        .child(pages::page_head(&pal, ail_core::i18n::tr("远程控制"), sub, vec![]));

    // ---------------- 开关卡片
    let state_pill = if s.running {
        widgets::pill(&pal, "运行中", pal.ok, tokens::mix(pal.ok, pal.surface, 15.0), 11.5)
    } else if s.enabled {
        widgets::pill(&pal, "启动失败", pal.err, tokens::mix(pal.err, pal.surface, 15.0), 11.5)
    } else {
        widgets::pill(&pal, "已停用", pal.on_surface_dim, pal.surface_3, 11.5)
    };
    let ow = owner.clone();
    let toggle_cb = move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
        ow.update(cx, |r, cx| {
            let on = !r.remote_snap.enabled;
            match r.remote_mgr.set_enabled(on) {
                Ok(()) => {
                    r.remote_snap = r.remote_mgr.snapshot();
                    r.toast(
                        if on { "已开启远程控制" } else { "已关闭远程控制" },
                        ToastLevel::Ok,
                        cx,
                    );
                }
                Err(e) => {
                    r.remote_snap = r.remote_mgr.snapshot();
                    r.toast(format!("开启失败：{e}"), ToastLevel::Error, cx);
                }
            }
            cx.notify();
        })
        .ok();
    };
    page = page.child(uf::switch_card(
        &pal,
        "remote-enable-switch",
        ail_core::i18n::tr("开启远程控制"),
        vec![state_pill.into_any_element()],
        ail_core::i18n::tr("开启后监听端口，手机可用配对链接或扫码直连；关闭即停止。"),
        s.running,
        toggle_cb,
    ));
    if !s.start_error.is_empty() && !s.running {
        page = page.child(uf::alert(&pal, "err", ail_core::i18n::tr("远程控制启动失败"), &s.start_error));
    }
    if !s.capture_error.is_empty() {
        page = page.child(uf::alert(&pal, "warn", ail_core::i18n::tr("抓屏失败"), &s.capture_error));
    }

    // ---------------- 配对链接（不再单独展示配对码）
    let ow_rot = owner.clone();
    let rotate_btn = widgets::btn_id(
        &pal,
        "remote-rotate-code",
        BtnKind::Outlined,
        Some("refresh"),
        ail_core::i18n::tr("重新生成链接"),
        true,
        true,
        move |_ev, _w, cx| {
            ow_rot
                .update(cx, |r, cx| {
                    r.remote_mgr.rotate_code();
                    r.remote_snap = r.remote_mgr.snapshot();
                    r.toast("已重新生成配对链接，旧链接立即失效", ToastLevel::Ok, cx);
                    cx.notify();
                })
                .ok();
        },
    );

    let link_txt = if s.qr_link.is_empty() {
        "（尚未生成）".to_string()
    } else {
        s.qr_link.clone()
    };
    let link_c = link_txt.clone();
    let ow_copy_link = owner.clone();
    let copy_link = widgets::btn_id(
        &pal,
        "remote-copy-link",
        BtnKind::Filled,
        Some("copy"),
        ail_core::i18n::tr("复制配对链接"),
        true,
        !s.qr_link.is_empty(),
        move |_ev, _w, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(link_c.clone()));
            ow_copy_link
                .update(cx, |r, cx| {
                    r.toast("已复制配对链接到剪贴板", ToastLevel::Ok, cx);
                })
                .ok();
        },
    );

    // 配对链接与二维码：链接完整展示，复制按钮独立放在链接下方。
    let qr_available = !s.qr_path.is_empty();
    let mut pair_card = card(&pal).child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(card_title(&pal, "key", ail_core::i18n::tr("配对链接"), vec![]))
            .child(rotate_btn),
    );
    if !s.running {
        pair_card = pair_card.child(
            div()
                .text_size(px(12.5))
                .text_color(pal.on_surface_var)
                .child(ail_core::i18n::tr("先开启远程控制")),
        );
    } else {
        let left = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .radius(tokens::R_S)
                    .bg(pal.surface_2)
                    .border_1()
                    .border_color(pal.outline_var)
                    .child(mono_wrap(&link_txt, 12.0, pal.on_surface, 46)),
            )
            .child(div().flex().flex_row().child(copy_link));
        if qr_available {
            pair_card = pair_card.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(18.0))
                    .child(left)
                    .child(
                        div()
                            .flex_none()
                            .radius(tokens::R_S)
                            .overflow_hidden()
                            .child(arc_gpui::gpui_kit::img(std::path::PathBuf::from(&s.qr_path)).w(px(184.0)).h(px(184.0))),
                    ),
            );
        } else {
            pair_card = pair_card.child(left);
        }
        if s.lan_ips.is_empty() {
            pair_card = pair_card.child(uf::alert(
                &pal,
                "warn",
                ail_core::i18n::tr("没有发现可用内网地址"),
                ail_core::i18n::tr("检查网络或启动 EasyTier / Tailscale，地址会自动刷新。"),
            ));
        }
    }
    page = page.child(pair_card);
    // ---------------- 连接地址（内网地址 + 跨网指引合并）
    let ow_easy = owner.clone();
    let easy_btn = widgets::btn_id(
        &pal,
        "remote-open-easytier",
        BtnKind::Outlined,
        Some("external"),
        "EasyTier",
        true,
        true,
        move |_ev, _w, cx| {
            ow_easy
                .update(cx, |r, cx| {
                    r.open_web("https://easytier.cn/", cx);
                })
                .ok();
        },
    );
    let ow_tail = owner.clone();
    let tail_btn = widgets::btn_id(
        &pal,
        "remote-open-tailscale",
        BtnKind::Outlined,
        Some("external"),
        "Tailscale",
        true,
        true,
        move |_ev, _w, cx| {
            ow_tail
                .update(cx, |r, cx| {
                    r.open_web("https://tailscale.com/", cx);
                })
                .ok();
        },
    );
    let addr_pill_text = if s.running {
        format!("{} 个地址", s.lan_ips.len())
    } else {
        "未开启".to_string()
    };
    let addr_pill = widgets::pill(
        &pal,
        &addr_pill_text,
        if !s.running { pal.on_surface_dim } else if s.lan_ips.is_empty() { pal.warn } else { pal.ok },
        pal.surface_2,
        11.0,
    );
    let mut addr_card = card(&pal).child(card_title(
        &pal,
        "wifi",
        ail_core::i18n::tr("连接地址"),
        vec![addr_pill.into_any_element()],
    ));
    if !s.running {
        addr_card = addr_card.child(
            div()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("开启后显示本机可用地址")),
        );
    } else if s.lan_ips.is_empty() {
        addr_card = addr_card.child(
            div()
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(ail_core::i18n::tr("暂无可用地址")),
        );
    } else {
        for ip in &s.lan_ips {
            addr_card = addr_card.child(
                div()
                    .w_full()
                    .font_family(tokens::MONO)
                    .text_size(px(12.5))
                    .text_color(pal.on_surface)
                    .child(format!("{ip}:{}", s.port)),
            );
        }
    }
    addr_card = addr_card
        .child(div().w_full().h(px(1.0)).bg(pal.outline_var))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(pal.on_surface_var)
                        .child(ail_core::i18n::tr("跨网先用 EasyTier / Tailscale 组网")),
                )
                .child(div().flex().flex_row().gap(px(8.0)).child(easy_btn).child(tail_btn)),
        );
    page = page.child(addr_card);
    // ---------------- 画面参数（由手机端设置，PC 只回显）
    let stream_mode = if s.stream_adaptive { "自适应" } else { "固定" };
    let stream_w = ail_core::remote::server::stream_width_for(s.stream_height);
    let screen_card = card(&pal)
        .child(card_title(&pal, "gauge", ail_core::i18n::tr("画面参数（手机端设置）"), vec![]))
        .child(kv_row(
            &pal,
            "模式",
            format!("{stream_mode} · {}p · {} fps", s.stream_height, s.target_fps),
            pal.on_surface,
        ))
        .child(kv_row(
            &pal,
            "输出画面",
            format!("{stream_w}×{}（16:9）· JPEG {}", s.stream_height, s.quality),
            pal.on_surface_var,
        ))
        .into_any_element();

    let conn_text = if s.link_count == 0 {
        "暂无".to_string()
    } else {
        ail_core::tf!("{} 台 · 直连 · {}", s.link_count, fmt_duration(s.connected_ms))
    };
    let conn_color = if s.link_count > 0 { pal.ok } else { pal.on_surface_var };
    let status_card = card(&pal)
        .child(card_title(&pal, "info", ail_core::i18n::tr("运行状态"), vec![]))
        .child(kv_row(
            &pal,
            "服务",
            if s.running { format!("监听 0.0.0.0:{}", s.port) } else { "已停用".into() },
            if s.running { pal.ok } else { pal.on_surface_dim },
        ))
        .child(kv_row(&pal, "手机连接", conn_text, conn_color))
        .child(kv_row(
            &pal,
            "实测帧率",
            if s.link_count > 0 { format!("{:.1} fps", s.observed_fps) } else { "—".into() },
            pal.on_surface_var,
        ))
        .child(kv_row(
            &pal,
            "当前画面",
            if s.frame_height > 0 {
                format!("{}×{}", s.frame_width, s.frame_height)
            } else {
                format!("{}×自动", s.frame_width)
            },
            pal.on_surface_var,
        ))
        .child(kv_row(&pal, "已发送帧", s.frames_sent.to_string(), pal.on_surface_var))
        .child(kv_row(&pal, "输入事件", s.inputs.to_string(), pal.on_surface_var))
        .into_any_element();

    page = page.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(14.0))
            .child(div().flex_1().min_w(px(0.0)).child(screen_card))
            .child(div().flex_1().min_w(px(0.0)).child(status_card)),
    );

    page.into_any_element()

}
