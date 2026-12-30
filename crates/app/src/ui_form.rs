use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
// 输入框、开关行、分段选择、表单行、弹窗外壳与 Markdown-lite 渲染辅助。

use crate::FluentBuilder;

use ail_core::models::OptionSpec;
use arc_gpui::gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use arc_gpui::gpui_kit::component::{Theme, ThemeMode};
use arc_gpui::gpui_kit::AppContext;
use std::time::Duration;
use arc_gpui::gpui_kit::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};

use crate::icons;
use crate::shell::Root;
use crate::tokens::{self, Palette, RadiusExt};
use crate::widgets;

/// 把应用调色板同步到 GPUI 组件主题（输入框文字/光标/占位文字/选区颜色跟随）。
pub fn sync_gpui_theme(pal: &Palette, cx: &mut App) {
    let dark = pal.dark;
    Theme::update(cx, move |t| {
        t.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
    });
    Theme::update(cx, |t| {
        t.colors.foreground = pal.on_surface;
        t.colors.muted_foreground = pal.on_surface_dim;
        t.colors.caret = pal.p;
        t.colors.primary = pal.p;
        t.colors.primary_foreground = pal.on_p;
        t.colors.background = pal.surface;
        t.colors.border = pal.outline;
        t.colors.input = pal.outline;
        t.colors.accent = pal.p_c;
        t.colors.accent_foreground = pal.on_p_c;
        t.colors.selection = tokens::alpha(pal.p, 0.26);
    });
}

// ------------------------------------------------------------ 输入状态缓存

pub fn input_ent(
    root: &mut Root,
    key: &str,
    window: &mut Window,
    cx: &mut Context<Root>,
    initial: &str,
    placeholder: &str,
    masked: bool,
) -> Entity<InputState> {
    if let Some(e) = root.inputs.get(key) {
        return e.clone();
    }
    let init = initial.to_string();
    let ph = placeholder.to_string();
    let e = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(ph)
            .masked(masked)
    });
    if !init.is_empty() {
        e.update(cx, |s, scx| s.set_value(init, window, scx));
    }
    root.inputs.insert(key.to_string(), e.clone());
    e
}

pub fn set_input(root: &mut Root, key: &str, val: &str, window: &mut Window, cx: &mut Context<Root>) {
    if let Some(e) = root.inputs.get(key).cloned() {
        e.update(cx, |s, scx| s.set_value(val.to_string(), window, scx));
    }
}

pub fn area_ent(
    root: &mut Root,
    key: &str,
    window: &mut Window,
    cx: &mut Context<Root>,
    initial: &str,
    placeholder: &str,
) -> Entity<TextareaState> {
    if let Some(e) = root.areas.get(key) {
        return e.clone();
    }
    let init = initial.to_string();
    let ph = placeholder.to_string();
    let e = cx.new(|cx| TextareaState::new(window, cx).placeholder(ph));
    if !init.is_empty() {
        e.update(cx, |s, scx| s.set_value(init, window, scx));
    }
    root.areas.insert(key.to_string(), e.clone());
    e
}

pub fn set_area(root: &mut Root, key: &str, val: &str, window: &mut Window, cx: &mut Context<Root>) {
    if let Some(e) = root.areas.get(key).cloned() {
        e.update(cx, |s, scx| s.set_value(val.to_string(), window, scx));
    }
}

pub fn val_of(root: &Root, cx: &App, key: &str) -> String {
    root.inputs
        .get(key)
        .map(|e| e.read(cx).value().to_string())
        .unwrap_or_default()
}

pub fn area_val(root: &Root, cx: &App, key: &str) -> String {
    root.areas
        .get(key)
        .map(|e| e.read(cx).value().to_string())
        .unwrap_or_default()
}

pub fn drop_prefix(root: &mut Root, prefix: &str) {
    root.inputs.retain(|k, _| !k.starts_with(prefix));
    root.areas.retain(|k, _| !k.starts_with(prefix));
}

// ------------------------------------------------------------ 输入渲染

pub fn render_input(
    pal: &Palette,
    state: &Entity<InputState>,
    mono: bool,
    height: f32,
    enabled: bool,
) -> AnyElement {
    let pal = *pal;
    let mut inp = Input::new(state)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .disabled(!enabled)
        .w_full()
        .text_color(pal.on_surface)
        .text_size(px(12.5));
    if mono {
        inp = inp.font_family(tokens::MONO);
    }
    let mut row = div()
        .w_full()
        .h(px(height))
        .flex()
        .items_center()
        .radius(tokens::R_S)
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var)
        .overflow_hidden()
        .child(div().flex_1().min_w(px(0.0)).h_full().child(inp));
    if !enabled {
        row = row.opacity(0.5);
    }
    row.into_any_element()
}

/// 密码输入框：右侧自绘 eye 按钮直接翻转 `InputState` 的 masked。
pub fn render_password(
    pal: &Palette,
    state: &Entity<InputState>,
    height: f32,
    cx: &App,
) -> AnyElement {
    let pal = *pal;
    let masked = state.read(cx).presentation().is_masked();
    let eye_state = state.clone();
    div()
        .w_full()
        .h(px(height))
        .flex()
        .items_center()
        .radius(tokens::R_S)
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var)
        .overflow_hidden()
        .child(
            div().flex_1().min_w(px(0.0)).h_full().child(
                Input::new(state)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    
                    .w_full()
                    .font_family(tokens::MONO)
                    .text_color(pal.on_surface)
                    .text_size(px(12.5)),
            ),
        )
        .child(
            div()
                .id(SharedString::from(format!("pw-eye-{:?}", state.entity_id())))
                .w(px(34.0))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface_3))
                .on_click(move |_ev, w, cx| {
                    eye_state.update(cx, |s, scx| {
                        s.toggle_masked(w, scx);
                    });
                })
                .child(icons::icon(if masked { "eyeoff" } else { "eye" }, 15.0, pal.on_surface_dim)),
        )
        .into_any_element()
}

pub fn render_area(
    pal: &Palette,
    state: &Entity<TextareaState>,
    height: f32,
    mono: bool,
) -> AnyElement {
    let pal = *pal;
    let mut t = Textarea::new(state)
        .appearance(false)
        .bordered(false)
        
        .h(px(height))
        .w_full()
        .text_color(pal.on_surface)
        .text_size(px(12.5));
    if mono {
        t = t.font_family(tokens::MONO);
    }
    div()
        .w_full()
        .h(px(height))
        .radius(tokens::R_S)
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var)
        .overflow_hidden()
        .child(t)
        .into_any_element()
}

// ------------------------------------------------------------ 表单零件

pub fn badge(pal: &Palette, text: &str, mono: bool, color: Hsla) -> AnyElement {
    let mut d = div()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(5.0))
        .bg(tokens::mix(color, pal.surface, 15.0))
        .text_color(color)
        .text_size(px(10.5))
        .whitespace_nowrap()
        .child(text.to_string());
    if mono {
        d = d.font_family(tokens::MONO);
    }
    d.into_any_element()
}

pub fn arg_badge(pal: &Palette, text: &str) -> AnyElement {
    badge(pal, text, true, pal.on_surface_var)
}

pub fn label_row(
    pal: &Palette,
    label: &str,
    badges: Vec<AnyElement>,
    unit: Option<String>,
) -> AnyElement {
    let mut l = div().flex().items_center().flex_wrap().gap(px(6.0)).child(
        div()
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.on_surface)
            .child(label.to_string()),
    );
    for b in badges {
        l = l.child(b);
    }
    let mut row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(l);
    if let Some(u) = unit {
        if !u.is_empty() {
            row = row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(pal.on_surface_dim)
                    .whitespace_nowrap()
                    .child(u),
            );
        }
    }
    row.into_any_element()
}

pub fn desc_text(pal: &Palette, text: &str) -> AnyElement {
    div()
        .mt(px(4.0))
        .text_size(px(11.5))
        .line_height(px(17.0))
        .text_color(pal.on_surface_dim)
        .child(text.to_string())
        .into_any_element()
}

pub fn field_block(
    pal: &Palette,
    label: &str,
    badges: Vec<AnyElement>,
    unit: Option<String>,
    control: AnyElement,
    desc: Option<String>,
) -> AnyElement {
    let mut b = div().w_full().min_w(px(0.0)).mb(px(16.0)).child(label_row(pal, label, badges, unit));
    b = b.child(div().mt(px(7.0)).child(control));
    if let Some(d) = desc.filter(|s| !s.trim().is_empty()) {
        b = b.child(desc_text(pal, &d));
    }
    b.into_any_element()
}

pub fn switch_card(
    pal: &Palette,
    id: &str,
    title: &str,
    badges: Vec<AnyElement>,
    desc: &str,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut b = div()
        .flex_none()
        .w_full()
        .mb(px(14.0))
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label_row(pal, title, badges, None)),
                )
                .child(widgets::switch(pal, id, on, on_click)),
        );
    if !desc.is_empty() {
        b = b.child(desc_text(pal, desc));
    }
    b.into_any_element()
}

/// 分段选择按钮：点击时先调用 `on_click_root`（更新 Root 字段），同时可选把值写入某个输入框。
pub fn seg_row(
    pal: &Palette,
    id_prefix: &str,
    current: &str,
    options: &[(String, String)],
    make_cb: impl Fn(usize, &str) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .p(px(3.0))
        .radius(tokens::R_FULL)
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var);
    for (i, (val, label)) in options.iter().enumerate() {
        let active = val == current;
        row = row.child(
            div()
                .id(SharedString::from(format!("{id_prefix}-{i}")))
                .px(px(14.0))
                .h(px(28.0))
                .radius(tokens::R_FULL)
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .bg(if active { pal.surface } else { tokens::transparent() })
                .text_color(if active { pal.p } else { pal.on_surface_var })
                .when(!active, |e| e.hover(move |s| s.bg(pal.surface_3)))
                .on_click(make_cb(i, val))
                .child(label.clone()),
        );
    }
    row.into_any_element()
}

/// 选项胶囊（写入某个 `InputState` 并刷新 Root 页面）。
pub fn input_option_pills(
    pal: &Palette,
    opts: &[OptionSpec],
    current: &str,
    target: Entity<InputState>,
    owner: &WeakEntity<Root>,
    id_prefix: &str,
) -> AnyElement {
    let mut list = opts.to_vec();
    if !current.is_empty() && !opts.iter().any(|o| o.value == current) {
        list.insert(0, OptionSpec { value: current.to_string(), label: ail_core::tf!("当前：{current}"), desc: None });
    }
    let mut row = div().flex().flex_wrap().gap(px(6.0));
    for (i, o) in list.iter().enumerate() {
        let sel = o.value == current;
        let v = o.value.clone();
        let tgt = target.clone();
        let ow = owner.clone();
        let mut b = div()
            .id(SharedString::from(format!("{id_prefix}-{i}")))
            .px(px(12.0))
            .min_h(px(30.0))
            .radius(tokens::R_FULL)
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(12.0))
            .bg(if sel { pal.p } else { pal.surface_2 })
            .text_color(if sel { pal.on_p } else { pal.on_surface_var })
            .border_1()
            .border_color(if sel { pal.p } else { pal.outline_var })
            .on_click(move |_ev, w, cx| {
                tgt.update(cx, |s, scx| s.set_value(v.clone(), w, scx));
                ow.update(cx, |_r, rcx| rcx.notify()).ok();
            });
        if let Some(d) = o.desc.as_ref().filter(|d| !d.is_empty()) {
            b = b.child(
                div()
                    .ml(px(5.0))
                    .text_size(px(10.5))
                    .opacity(0.75)
                    .child(d.clone()),
            );
        }
        b = b.child(o.label.clone());
        row = row.child(b);
    }
    row.into_any_element()
}

/// 弹窗外壳：半透明遮罩 + 居中卡片（固定头、可伸缩体、固定底栏）。
#[allow(clippy::too_many_arguments)]
pub fn modal_shell(
    pal: &Palette,
    id: &str,
    width: f32,
    height: f32,
    head: AnyElement,
    body: AnyElement,
    foot: Option<AnyElement>,
    close_weak: WeakEntity<Root>,
) -> AnyElement {
    modal_shell_impl(pal, id, width, height, head, body, foot, close_weak, true)
}

/// 与 `modal_shell` 相同，但不给卡片加内建入场动画；由外层负责统一的打开/关闭动画（编辑服务弹窗使用）。
#[allow(clippy::too_many_arguments)]
pub fn modal_shell_plain(
    pal: &Palette,
    id: &str,
    width: f32,
    height: f32,
    head: AnyElement,
    body: AnyElement,
    foot: Option<AnyElement>,
    close_weak: WeakEntity<Root>,
) -> AnyElement {
    modal_shell_impl(pal, id, width, height, head, body, foot, close_weak, false)
}

#[allow(clippy::too_many_arguments)]
fn modal_shell_impl(
    pal: &Palette,
    id: &str,
    width: f32,
    height: f32,
    head: AnyElement,
    body: AnyElement,
    foot: Option<AnyElement>,
    close_weak: WeakEntity<Root>,
    animate_card: bool,
) -> AnyElement {
    let scrim = div()
        .id(SharedString::from(format!("scrim-{id}")))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
        .absolute()
        .inset_0()
        .bg(tokens::alpha(tokens::c(0x000000), if pal.dark { 0.52 } else { 0.36 }))
        .on_click(move |_ev, _w, cx| {
            close_weak.update(cx, |r, cx| r.close_modal(cx)).ok();
        });

    let mut card = div()
        .id(SharedString::from(format!("card-{id}")))
        .relative()
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .radius(tokens::R_XL)
        .bg(pal.surface)
        .border_1()
        .border_color(pal.outline_var)
        .shadow(tokens::shadow(4, pal.dark))
        .overflow_hidden()
        .occlude()
        .on_click(|_ev, _w, cx| {
            cx.stop_propagation();
        })
        .child(head)
        .child(div().flex_1().min_h(px(0.0)).flex().flex_col().overflow_hidden().child(body));
    if let Some(f) = foot {
        card = card.child(f);
    }

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(scrim)
        .child(if animate_card && crate::tokens::anim_enabled() {
            card.with_animation(
                SharedString::from(format!("modal-in-{}", id)),
                Animation::new(Duration::from_millis(220)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                |el, delta| el.opacity(0.15 + 0.85 * delta).top(px(18.0 * (1.0 - delta))),
            )
            .into_any_element()
        } else {
            card.into_any_element()
        })
        .into_any_element()
}

pub fn modal_head(pal: &Palette, title: &str, sub: &str, close_id: &str, entity: &WeakEntity<Root>) -> AnyElement {
    let e = entity.clone();
    div()
        .flex_none()
        .w_full()
        .px(px(22.0))
        .py(px(16.0))
        .border_b_1()
        .border_color(pal.outline_var)
        .flex()
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(12.0))
                        .text_color(pal.on_surface_dim)
                        .truncate()
                        .child(sub.to_string()),
                ),
        )
        .child(widgets::icon_btn(pal, close_id, "close", 32.0, pal.on_surface_var, move |_ev, _w, cx| {
            e.update(cx, |r, cx| r.close_modal(cx)).ok();
        }))
        .into_any_element()
}

pub fn modal_foot(pal: &Palette, buttons: Vec<AnyElement>) -> AnyElement {
    let mut row = div()
        .w_full()
        .px(px(22.0))
        .py(px(14.0))
        .border_t_1()
        .border_color(pal.outline_var)
        .flex()
        .items_center()
        .justify_end()
        .gap(px(10.0));
    for b in buttons {
        row = row.child(b);
    }
    div()
        .flex_none()
        .w_full()
        .child(row)
        .into_any_element()
}

/// 状态提示条（ok/err/info）。
pub fn alert(pal: &Palette, kind: &str, title: &str, detail: &str) -> AnyElement {
    let col = match kind {
        "err" => pal.err,
        "ok" => pal.ok,
        _ => pal.p,
    };
    let mut txt = div().flex_1().min_w(px(0.0)).child(
        div()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.on_surface)
            .child(title.to_string()),
    );
    if !detail.is_empty() {
        txt = txt.child(
            div()
                .mt(px(3.0))
                .text_size(px(11.5))
                .text_color(pal.on_surface_var)
                .child(detail.to_string()),
        );
    }
    div()
        .w_full()
        .mb(px(12.0))
        .p(px(12.0))
        .radius(tokens::R_M)
        .bg(tokens::mix(col, pal.surface, 14.0))
        .border_1()
        .border_color(tokens::mix(col, tokens::transparent(), 45.0))
        .flex()
        .items_start()
        .gap(px(10.0))
        .child(icons::icon(if kind == "err" { "warn" } else if kind == "ok" { "check" } else { "info" }, 16.0, col))
        .child(txt)
        .into_any_element()
}

// ------------------------------------------------------------ Markdown-lite（版本说明渲染）

pub fn md_lite(pal: &Palette, md: &str) -> AnyElement {
    let mut col = div().w_full().flex().flex_col().gap(px(5.0));
    let mut in_code = false;
    for raw in md.replace("\r\n", "\n").lines() {
        let line = raw.trim_end();
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            col = col.child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .font_family(tokens::MONO)
                    .text_size(px(11.5))
                    .px(px(10.0))
                    .py(px(3.0))
                    .radius(tokens::R_XS)
                    .bg(pal.surface_2)
                    .child(line.to_string()),
            );
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("### ") {
            col = col.child(
                div()
                    .mt(px(6.0))
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.on_surface)
                    .child(inline_md(pal, rest)),
            );
        } else if let Some(rest) = t.strip_prefix("## ").or_else(|| t.strip_prefix("# ")) {
            col = col.child(
                div()
                    .mt(px(8.0))
                    .text_size(px(14.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.on_surface)
                    .child(inline_md(pal, rest)),
            );
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("• ")) {
            col = col.child(
                div()
                    .pl(px(10.0))
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(pal.on_surface_var)
                    .child(div().flex_none().text_color(pal.p).child("•"))
                    .child(div().flex_1().min_w(px(0.0)).child(inline_md(pal, rest))),
            );
        } else {
            col = col.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(19.0))
                    .text_color(pal.on_surface_var)
                    .child(inline_md(pal, t)),
            );
        }
    }
    col.into_any_element()
}

/// 把普通文本按空格 / 长度切成可换行的小片段（保证 flex_wrap 在单词或中文短段间自然折行，不横向溢出）。
fn plain_chunks(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_n = 0usize;
    for ch in s.chars() {
        cur.push(ch);
        cur_n += 1;
        if ch == ' ' || cur_n >= 28 {
            out.push(std::mem::take(&mut cur));
            cur_n = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn push_plain_parts(parts: &mut Vec<AnyElement>, s: &str) {
    for c in plain_chunks(s) {
        parts.push(div().child(c).into_any_element());
    }
}

fn inline_md(pal: &Palette, text: &str) -> AnyElement {
    let mut parts: Vec<AnyElement> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next_b = rest.find("**").map(|i| (i, 2usize));
        let next_c = rest.find('`').map(|i| (i, 1usize));
        let chosen = match (next_b, next_c) {
            (Some(a), Some(b)) => if a.0 <= b.0 { Some(a) } else { Some(b) },
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        match chosen {
            Some((idx, _)) if idx > 0 => {
                push_plain_parts(&mut parts, &rest[..idx]);
                rest = &rest[idx..];
            }
            Some((0, 2)) => {
                if let Some(end) = rest[2..].find("**") {
                    for c in plain_chunks(&rest[2..2 + end]) {
                        parts.push(div().font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface).child(c).into_any_element());
                    }
                    rest = &rest[2 + end + 2..];
                } else {
                    push_plain_parts(&mut parts, rest);
                    rest = "";
                }
            }
            Some((0, _)) => {
                if let Some(end) = rest[1..].find('`') {
                    parts.push(
                        div()
                            .font_family(tokens::MONO)
                            .text_size(px(11.5))
                            .px(px(4.0))
                            .rounded(px(4.0))
                            .bg(pal.surface_2)
                            .child(rest[1..1 + end].to_string())
                            .into_any_element(),
                    );
                    rest = &rest[1 + end + 1..];
                } else {
                    push_plain_parts(&mut parts, rest);
                    rest = "";
                }
            }
            Some(_) => { push_plain_parts(&mut parts, rest); rest = ""; }
            None => {
                push_plain_parts(&mut parts, rest);
                rest = "";
            }
        }
    }
    div().flex().flex_wrap().items_center().w_full().min_w(px(0.0)).children(parts).into_any_element()
}

/// 服务图标（优先本地 PNG，回退内置矢量图标）。
pub fn svc_glyph(pal: &Palette, logo_path: Option<&str>, icon_name: &str, box_sz: f32, ico_sz: f32, accent: Hsla) -> AnyElement {
    let mut g = div()
        .flex_none()
        .w(px(box_sz))
        .h(px(box_sz))
        .rounded(px(9.0))
        .bg(tokens::mix(accent, pal.surface, 18.0))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden();
    if let Some(p) = logo_path.filter(|p| std::path::Path::new(p).is_file()) {
        g = g.child(
            arc_gpui::gpui_kit::img(std::path::PathBuf::from(p))
                .w(px(box_sz - 8.0))
                .h(px(box_sz - 8.0))
                .rounded(px(6.0)),
        );
    } else {
        g = g.child(icons::icon(icon_name, ico_sz, accent));
    }
    g.into_any_element()
}
