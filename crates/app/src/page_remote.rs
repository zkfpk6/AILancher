//! v2.0.0「远程控制」页：在 AILancher 里开启手机远程、展示配对链接与二维码、
//! 实时查看全部内网地址、画面参数与运行状态。宿主与配对都在 PC 侧 AILancher 本体完成；画面分辨率/帧率由手机侧设置。
//! v2.3.0 起同页提供 Android App 下载二维码（`Android` 卡片），未装手机端时不用另开浏览器找仓库。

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

fn kv_row(pal: &Palette, k: String, v: String, v_color: Hsla) -> AnyElement {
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
                .child(k),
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
        ail_core::tf!("{} 分 {} 秒", m, format!("{s:02}"))
    } else {
        ail_core::tf!("{} 秒", s)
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
        ail_core::tf!("启动失败：{}", ail_core::i18n::tr_dynamic(s.start_error.clone()))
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
        widgets::pill(&pal, ail_core::i18n::tr("运行中"), pal.ok, tokens::mix(pal.ok, pal.surface, 15.0), 11.5)
    } else if s.enabled {
        widgets::pill(&pal, ail_core::i18n::tr("启动失败"), pal.err, tokens::mix(pal.err, pal.surface, 15.0), 11.5)
    } else {
        widgets::pill(&pal, ail_core::i18n::tr("已停用"), pal.on_surface_dim, pal.surface_3, 11.5)
    };
    let ow = owner.clone();
    let toggle_cb = move |_ev: &ClickEvent, _w: &mut Window, cx: &mut App| {
        ow.update(cx, |r, cx| {
            let on = !r.remote_snap.enabled;
            match r.remote_mgr.set_enabled(on) {
                Ok(()) => {
                    r.remote_snap = r.remote_mgr.snapshot();
                    r.toast(
                        if on {
                            ail_core::i18n::tr("已开启远程控制")
                        } else {
                            ail_core::i18n::tr("已关闭远程控制")
                        },
                        ToastLevel::Ok,
                        cx,
                    );
                }
                Err(e) => {
                    r.remote_snap = r.remote_mgr.snapshot();
                    r.toast(ail_core::tf!("开启失败：{}", e), ToastLevel::Error, cx);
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
        page = page.child(uf::alert(
            &pal,
            "err",
            ail_core::i18n::tr("远程控制启动失败"),
            &ail_core::i18n::tr_dynamic(s.start_error.clone()),
        ));
    }
    if !s.capture_error.is_empty() {
        page = page.child(uf::alert(
            &pal,
            "warn",
            ail_core::i18n::tr("抓屏失败"),
            &ail_core::i18n::tr_dynamic(s.capture_error.clone()),
        ));
    }

    // 关闭远程控制时只保留开关与错误提示，配对、下载、地址、参数、状态全部收起。
    if !s.running {
        return page.into_any_element();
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
                    r.toast(
                        ail_core::i18n::tr("已重新生成配对链接，旧链接立即失效"),
                        ToastLevel::Ok,
                        cx,
                    );
                    cx.notify();
                })
                .ok();
        },
    );

    let link_txt = if s.qr_link.is_empty() {
        ail_core::i18n::tr("（尚未生成）").to_string()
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
        ail_core::i18n::tr("复制链接"),
        true,
        !s.qr_link.is_empty(),
        move |_ev, _w, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(link_c.clone()));
            ow_copy_link
                .update(cx, |r, cx| {
                    r.toast(ail_core::i18n::tr("已复制配对链接到剪贴板"), ToastLevel::Ok, cx);
                })
                .ok();
        },
    );

    // 配对卡：左边二维码，右边操作与链接。二维码只保留一张，Android 下载收成一行。
    let qr_available = !s.qr_path.is_empty();
    let mut pair_card = card(&pal).child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(card_title(&pal, "key", ail_core::i18n::tr("配对"), vec![]))
            .child(rotate_btn),
    );
    if qr_available {
        let qr_block = div()
            .flex_none()
            .w(px(188.0))
            .h(px(188.0))
            .radius(tokens::R_S)
            .overflow_hidden()
            .bg(pal.surface)
            .border_1()
            .border_color(pal.outline_var)
            .child(
                arc_gpui::gpui_kit::img(std::path::PathBuf::from(&s.qr_path))
                    .w(px(188.0))
                    .h(px(188.0)),
            );
        let link_box = div()
            .w_full()
            .min_w(px(0.0))
            .radius(tokens::R_XS)
            .bg(pal.surface_2)
            .px(px(12.0))
            .py(px(10.0))
            .child(mono_wrap(&link_txt, 10.5, pal.on_surface_var, 30));
        pair_card = pair_card.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(20.0))
                .child(qr_block)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.on_surface)
                                .child(ail_core::i18n::tr("用手机扫码配对")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(pal.on_surface_var)
                                .child(ail_core::i18n::tr("打开 AILancher Android → 扫一扫，或在“添加设备”里粘贴链接")),
                        )
                        .child(link_box)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(copy_link),
                        ),
                ),
        );
    } else {
        pair_card = pair_card.child(uf::alert(
            &pal,
            "warn",
            ail_core::i18n::tr("二维码生成中"),
            ail_core::i18n::tr("稍等片刻会自动刷新；也可以复制配对链接手动发给手机。"),
        ));
        pair_card = pair_card.child(div().flex().flex_row().child(copy_link));
    }
    if s.lan_ips.is_empty() && s.extra_addrs.is_empty() {
        pair_card = pair_card.child(uf::alert(
            &pal,
            "warn",
            ail_core::i18n::tr("没有发现可用内网地址"),
            ail_core::i18n::tr("检查网络或启动 EasyTier / Tailscale，地址会自动刷新。"),
        ));
    }

    // 单行 Android 下载入口：不再放第二张二维码。
    let ow_open_app = owner.clone();
    let open_app_btn = widgets::btn_id(
        &pal,
        "remote-open-android",
        BtnKind::Outlined,
        Some("external"),
        ail_core::i18n::tr("Android 下载"),
        true,
        true,
        move |_ev, _w, cx| {
            ow_open_app
                .update(cx, |r, cx| {
                    r.open_web(ail_core::remote::ANDROID_APP_URL, cx);
                })
                .ok();
        },
    );
    pair_card = pair_card
        .child(div().w_full().h(px(1.0)).bg(pal.outline_var))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(icons::icon("phone", 16.0, pal.p))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(pal.on_surface)
                                .child(ail_core::i18n::tr("还没装手机端？")),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.on_surface_dim)
                                .child(ail_core::i18n::tr("Android 安装包从 GitHub Release 下载")),
                        ),
                )
                .child(open_app_btn),
        );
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
    let addr_count = s.address_count();
    let addr_pill_text = if s.running {
        ail_core::tf!("{} 个地址", addr_count)
    } else {
        ail_core::i18n::tr("未开启").to_string()
    };
    let addr_pill = widgets::pill(
        &pal,
        &addr_pill_text,
        if !s.running { pal.on_surface_dim } else if s.lan_ips.is_empty() && s.extra_addrs.is_empty() { pal.warn } else { pal.ok },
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
    } else if s.lan_ips.is_empty() && s.extra_addrs.is_empty() {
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
    // 手动追加的地址：网卡没枚举到的 IPv4（跨网固定 IP、别的网段）由用户自己加，端口与远程端口一致。
    for (i, addr) in s.extra_addrs.iter().enumerate() {
        let addr_owned = addr.clone();
        let del_id = format!("remote-del-addr-{i}");
        let ow_del = owner.clone();
        let del_btn = widgets::btn_id(
            &pal,
            del_id,
            BtnKind::Text,
            Some("trash"),
            ail_core::i18n::tr("删除"),
            true,
            true,
            move |_ev, _w, cx| {
                let a = addr_owned.clone();
                ow_del
                    .update(cx, |r, cx| {
                        r.remote_mgr.remove_extra_addr(&a);
                        r.remote_snap = r.remote_mgr.snapshot();
                        r.toast(ail_core::tf!("已删除地址 {}", a), ToastLevel::Ok, cx);
                        cx.notify();
                    })
                    .ok();
            },
        );
        addr_card = addr_card.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(tokens::MONO)
                                .text_size(px(12.5))
                                .text_color(pal.on_surface)
                                .child(addr.clone()),
                        )
                        .child(widgets::pill(
                            &pal,
                            ail_core::i18n::tr("手动"),
                            pal.on_surface_var,
                            pal.surface_2,
                            10.0,
                        )),
                )
                .child(del_btn),
        );
    }
    let addr_in = uf::input_ent(
        root,
        "remote-addr",
        _window,
        _cx,
        "",
        ail_core::i18n::tr("输入 IPv4 地址（与远程端口一致）"),
        false,
    );
    let ow_add = owner.clone();
    let add_btn = widgets::btn_id(
        &pal,
        "remote-add-addr",
        BtnKind::Filled,
        Some("plus"),
        ail_core::i18n::tr("添加"),
        true,
        true,
        move |_ev, w, cx| {
            ow_add
                .update(cx, |r, cx| {
                    let raw = uf::val_of(r, cx, "remote-addr");
                    match r.remote_mgr.add_extra_addr(&raw) {
                        Ok(shown) => {
                            uf::set_input(r, "remote-addr", "", w, cx);
                            r.remote_snap = r.remote_mgr.snapshot();
                            r.toast(ail_core::tf!("已添加地址 {}", shown), ToastLevel::Ok, cx);
                        }
                        Err(e) => r.toast(e, ToastLevel::Error, cx),
                    }
                    cx.notify();
                })
                .ok();
        },
    );
    addr_card = addr_card.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(uf::render_input(&pal, &addr_in, true, 34.0, true)),
            )
            .child(add_btn),
    );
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
    // ---------------- 画面参数（由 Android 侧设置，Windows 只回显）
    let stream_mode = if s.stream_adaptive {
        ail_core::i18n::tr("自适应")
    } else {
        ail_core::i18n::tr("固定")
    };
    let stream_w = ail_core::remote::server::stream_width_for(s.stream_height);
    let screen_card = card(&pal)
        .child(card_title(&pal, "gauge", ail_core::i18n::tr("画面参数（Android 设置）"), vec![]))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("模式").to_string(),
            ail_core::tf!("{} · {}p · {} fps", stream_mode, s.stream_height, s.target_fps),
            pal.on_surface,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("输出画面").to_string(),
            ail_core::tf!("{}×{}（16:9）· JPEG {}", stream_w, s.stream_height, s.quality),
            pal.on_surface_var,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("目标码率").to_string(),
            if s.stream_kbps > 0 {
                format!("{:.1} Mbps（{} kbps）", s.stream_kbps as f64 / 1000.0, s.stream_kbps)
            } else {
                ail_core::i18n::tr("不限制（按分辨率）").to_string()
            },
            pal.on_surface_var,
        ))
        .into_any_element();

    let conn_text = if s.link_count == 0 {
        ail_core::i18n::tr("暂无").to_string()
    } else {
        ail_core::tf!(
            "{} 台 · 直连 · {}",
            s.link_count,
            fmt_duration(s.connected_ms)
        )
    };
    let conn_color = if s.link_count > 0 { pal.ok } else { pal.on_surface_var };
    let status_card = card(&pal)
        .child(card_title(&pal, "info", ail_core::i18n::tr("运行状态"), vec![]))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("服务").to_string(),
            if s.running {
                ail_core::tf!("监听 0.0.0.0:{}", s.port)
            } else {
                ail_core::i18n::tr("已停用").to_string()
            },
            if s.running { pal.ok } else { pal.on_surface_dim },
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("手机连接").to_string(),
            conn_text,
            conn_color,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("实测帧率").to_string(),
            if s.link_count > 0 {
                ail_core::tf!("{:.1} fps", s.observed_fps)
            } else {
                "—".into()
            },
            pal.on_surface_var,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("当前画面").to_string(),
            if s.frame_height > 0 {
                format!("{}×{}", s.frame_width, s.frame_height)
            } else {
                ail_core::tf!("{}×自动", s.frame_width)
            },
            pal.on_surface_var,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("已发送帧").to_string(),
            s.frames_sent.to_string(),
            pal.on_surface_var,
        ))
        .child(kv_row(
            &pal,
            ail_core::i18n::tr("输入事件").to_string(),
            s.inputs.to_string(),
            pal.on_surface_var,
        ))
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
