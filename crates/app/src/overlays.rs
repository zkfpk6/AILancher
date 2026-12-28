//! 浮层：toast 与右键菜单。

use std::time::Duration;

use arc_gpui::gpui_kit::{
    Animation, AnyElement, AnimationExt, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, div, px,
};

use crate::icons;
use crate::shell::{Root, Toast, ToastLevel};
use crate::tokens::{self, Palette, RadiusExt};

/// 右键菜单（`#ctxMenu`）。
pub struct CtxMenu {
    pub id: String,
    pub title: String,
    pub x: f32,
    pub y: f32,
}

/// 菜单项动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CtxAction {
    Edit,
    Params,
    Folder,
    Delete,
}

/// 进程右键菜单（`#procMenu`）。
pub struct ProcMenu {
    pub pid: u32,
    pub name: String,
    pub x: f32,
    pub y: f32,
}

/// 进程菜单项动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProcAction {
    Locate,
    CopyPid,
    Kill,
}

/// `.ctx-menu`（进程版：定位到 exe / 复制 PID / 结束进程）。
pub fn proc_menu(pal: &Palette, menu: &ProcMenu, entity: &WeakEntity<Root>) -> impl IntoElement {
    let item = |icon: &'static str, text: String, action: ProcAction, danger: bool| -> AnyElement {
        let pal = *pal;
        let e = entity.clone();
        div()
            .id(SharedString::from(format!("proc-menu-{action:?}")))
            .occlude()
            .flex()
            .items_center()
            .gap(px(9.0))
            .py(px(8.0))
            .px(px(10.0))
            .radius(9.0)
            .text_size(px(12.5))
            .text_color(if danger { pal.err } else { pal.on_surface })
            .cursor_pointer()
            .hover(move |s| {
                s.bg(if danger {
                    tokens::mix(pal.err, tokens::transparent(), 14.0)
                } else {
                    pal.surface_3
                })
            })
            .on_click(move |_ev, _w, cx| {
                e.update(cx, |root, cx| root.proc_action(action, cx)).ok();
            })
            .child(icons::icon(icon, 15.0, if danger { pal.err } else { pal.on_surface }))
            .child(div().child(text))
            .into_any_element()
    };
    div()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
        .absolute()
        .left(px(menu.x))
        .top(px(menu.y))
        .min_w(px(184.0))
        .p(px(6.0))
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var)
        .radius(14.0)
        .shadow(tokens::shadow(3, pal.dark))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .max_w(px(240.0))
                .pt(px(5.0))
                .px(px(10.0))
                .pb(px(4.0))
                .font_family(tokens::MONO)
                .text_size(px(10.5))
                .text_color(pal.on_surface_dim)
                .truncate()
                .child(format!("{} · PID {}", menu.name, menu.pid)),
        )
        .child(item("folder", ail_core::i18n::tr("定位到可执行文件").into(), ProcAction::Locate, false))
        .child(item("copy", ail_core::i18n::tr("复制 PID").into(), ProcAction::CopyPid, false))
        .child(div().h(px(1.0)).bg(pal.outline_var).mx(px(6.0)).my(px(4.0)))
        .child(item("stop", ail_core::i18n::tr("结束进程").into(), ProcAction::Kill, true))
}

/// `.toasts`：窗口底部居中的一列。
pub fn toasts(pal: &Palette, items: &[Toast]) -> impl IntoElement {
    div()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(26.0))
        .px(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .children(items.iter().map(|t| toast(pal, t)))
}

/// `.toast`：图标 + 文本。入场 200ms 淡入上移，出场 180ms 淡出下移。
fn toast(pal: &Palette, t: &Toast) -> impl IntoElement {
    let (icon, bg, fg) = match t.level {
        ToastLevel::Error => ("warn", pal.err_c, tokens::c(0xFFFFFF)),
        ToastLevel::Ok => ("check", pal.surface_4, pal.on_surface),
        ToastLevel::Info => ("info", pal.surface_4, pal.on_surface),
    };

    let base = div()
        .relative()
        .flex()
        .items_center()
        .gap(px(10.0))
        .py(px(12.0))
        .px(px(18.0))
        .radius(tokens::R_XS)
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.5))
        .max_w(px(560.0))
        .shadow(tokens::shadow(2, pal.dark))
        .child(div().flex_none().child(icons::icon(icon, 16.0, fg)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .line_height(px(18.0))
                .whitespace_normal()
                .child(t.text.clone()),
        );

    if t.dying {
        base.with_animation(
            SharedString::from(format!("toast-out-{}", t.id)),
            Animation::new(Duration::from_millis(180)),
            |el, delta| el.opacity(1.0 - delta).top(px(6.0 * delta)),
        )
    } else {
        base.with_animation(
            SharedString::from(format!("toast-in-{}", t.id)),
            Animation::new(Duration::from_millis(200)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
            |el, delta| el.opacity(delta).top(px(8.0 * (1.0 - delta))),
        )
    }
}

/// 铺满窗口的透明层：点在菜单以外时收起菜单。
///
/// 用「鼠标抬起」而不是「按下」来关，这样菜单项自己的点击先触发、再收菜单。
pub fn dismiss(entity: &WeakEntity<Root>) -> impl IntoElement {
    let e = entity.clone();
    let e2 = e.clone();
    div()
        .id("ctx-dismiss")
        .occlude()
        .absolute()
        .inset(px(0.0))
        .on_mouse_down(MouseButton::Left, move |_ev, _w, cx| {
            e.update(cx, |root, cx| {
                root.ctx = None;
                root.proc_ctx = None;
                root.close_ctx();
                cx.notify();
            })
            .ok();
        })
        .on_mouse_down(MouseButton::Right, move |_ev, _w, cx| {
            e2.update(cx, |root, cx| {
                root.ctx = None;
                root.proc_ctx = None;
                root.close_ctx();
                cx.notify();
            })
            .ok();
        })
}

/// `.ctx-menu`
pub fn ctx_menu(pal: &Palette, menu: &CtxMenu, entity: &WeakEntity<Root>) -> impl IntoElement {
    div()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
        .absolute()
        .left(px(menu.x))
        .top(px(menu.y))
        .min_w(px(184.0))
        .p(px(6.0))
        .bg(pal.surface_2)
        .border_1()
        .border_color(pal.outline_var)
        .radius(14.0)
        .shadow(tokens::shadow(3, pal.dark))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .max_w(px(240.0))
                .pt(px(5.0))
                .px(px(10.0))
                .pb(px(4.0))
                .font_family(tokens::MONO)
                .text_size(px(10.5))
                .text_color(pal.on_surface_dim)
                .truncate()
                .child(menu.title.clone()),
        )
        .child(ctx_item(
            pal,
            "tune",
            ail_core::i18n::tr("编辑服务模板（Schema）"),
            CtxAction::Edit,
            false,
            entity,
        ))
        .child(ctx_item(
            pal,
            "code",
            ail_core::i18n::tr("编辑参数（用户配置）"),
            CtxAction::Params,
            false,
            entity,
        ))
        .child(ctx_item(
            pal,
            "folder",
            ail_core::i18n::tr("打开程序目录"),
            CtxAction::Folder,
            false,
            entity,
        ))
        .child(div().h(px(1.0)).bg(pal.outline_var).mx(px(6.0)).my(px(4.0)))
        .child(ctx_item(
            pal,
            "trash",
            ail_core::i18n::tr("删除服务…"),
            CtxAction::Delete,
            true,
            entity,
        ))
}

/// `button.ctx-item`
fn ctx_item(
    pal: &Palette,
    icon: &'static str,
    text: &'static str,
    action: CtxAction,
    danger: bool,
    entity: &WeakEntity<Root>,
) -> impl IntoElement {
    let pal = *pal;
    let e = entity.clone();
    div()
        .id(SharedString::from(format!("ctx-item-{action:?}")))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .gap(px(9.0))
        .py(px(8.0))
        .px(px(10.0))
        .radius(9.0)
        .text_size(px(12.5))
        .text_color(if danger { pal.err } else { pal.on_surface })
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if danger {
                tokens::mix(pal.err, tokens::transparent(), 14.0)
            } else {
                pal.surface_3
            })
        })
        .on_click(move |_ev, _w, cx| {
            e.update(cx, |root, cx| root.ctx_action(action, cx)).ok();
        })
        .child(icons::icon(
            icon,
            15.0,
            if danger { pal.err } else { pal.on_surface },
        ))
        .child(div().child(text))
}
