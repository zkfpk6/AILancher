use arc_gpui::gpui_kit::component::scroll::ScrollableElement;
// 全部弹窗（与 C# `#modal` 对齐）：删除服务、配置 JSON、新增配置、版本与更新、检查更新进度、采样历史+详情、释放内存、更新日志、退出确认、新增/编辑服务。

use crate::FluentBuilder;

use std::time::{Duration, Instant};

use ail_core::models::ServiceDef;
use ail_core::{memrel, svcgen};
use arc_gpui::gpui_kit::{
    canvas, div, point, px, Animation, AnimationExt, AnyElement, App, Bounds, Context, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, PathBuilder, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity, Window,
};

use crate::config_form;
use crate::drawer;
use crate::icons;
use crate::jobs::{self, fmt_ts_local};
use crate::shell::{Root, ToastLevel, VERSION};
use crate::tokens::{self, Palette, RadiusExt};
use crate::ui_form as uf;
use crate::widgets::{self, BtnKind};
use crate::{fmt_bytes, rail};

#[derive(Clone)]
pub enum Modal {
    DeleteSvc(DeleteSvcState),
    Config(ConfigModalState),
    NewConfig(NewConfigModalState),
    Version(VersionModalState),
    SelfUpdate(SelfUpdateModalState),
    Check,
    History(HistoryModalState),
    Release(ReleaseModalState),
    Notes,
    Quit,
    Svc(crate::svc_modal::SvcModalState),
    PickSchema,
}

#[derive(Clone)]
pub struct DeleteSvcState {
    pub id: String,
    pub busy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConfigView {
    Form,
    Source,
}

#[derive(Clone)]
pub struct ConfigModalState {
    pub svc_id: String,
    pub key: String,
    pub busy: bool,
    pub status: Option<(String, String)>,
    pub schema: Option<serde_json::Value>,
    pub data: serde_json::Value,
    pub tab: ConfigView,
    pub show_all_model: bool,
    pub show_all_server: bool,
    pub dirty: bool,
    pub confirm_delete: bool,
    pub parse_error: Option<String>,
}

#[derive(Clone)]
pub struct NewConfigModalState {
    pub svc_id: String,
    pub copy_from: String,
}

impl NewConfigModalState {
    pub fn new(svc_id: &str) -> Self {
        Self { svc_id: svc_id.to_string(), copy_from: String::new() }
    }
}

#[derive(Clone)]
pub struct VersionModalState {
    pub svc_id: String,
    pub sel_tag: Option<String>,
}

/// 「关于 → 检查更新」：查询 GitHub 上 AILancher 自身最新 Release 的弹窗状态。
#[derive(Clone, Default)]
pub struct SelfUpdateModalState {
    pub checking: bool,
    pub info: Option<ail_core::updates::SelfUpdateInfo>,
    pub error: Option<String>,
    pub installing: bool,
    pub install_msg: String,
    pub install_error: Option<String>,
    pub install_done: bool,
    /// 更新进度快照（下载字节 / 总字节 / 实时速度 / 阶段）。
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: f64,
    /// 1 下载中，2 解压中，3 安装中，4 完成
    pub phase: u8,
}

#[derive(Clone)]
pub struct HistoryModalState {
    pub days: Vec<ail_core::history::HistoryDayInfo>,
    pub date: String,
    pub records: Vec<ail_core::history::SampleRecord>,
    pub shown: usize,
    pub clear_day_arm: bool,
    pub clear_all_arm: bool,
    pub detail_ts: Option<u64>,
    pub last_refresh: Instant,
}

impl HistoryModalState {
    pub fn load(store: &ail_core::history::SampleHistoryStore, date: String) -> Self {
        let days = store.days();
        let records = store.read_day(Some(&date));
        Self {
            days,
            date,
            records,
            shown: 200,
            clear_day_arm: false,
            clear_all_arm: false,
            detail_ts: None,
            last_refresh: Instant::now(),
        }
    }

    pub fn reload_for(&mut self, store: &ail_core::history::SampleHistoryStore, date: Option<String>) {
        self.days = store.days();
        if let Some(d) = date {
            self.date = d;
        }
        self.records = store.read_day(Some(&self.date));
        self.clear_day_arm = false;
        self.clear_all_arm = false;
        self.last_refresh = Instant::now();
    }
}

#[derive(Clone, Default)]
pub struct ReleaseModalState {
    pub busy: bool,
    pub confirm_full: bool,
    pub result: Option<memrel::ReleaseResult>,
}

pub fn render(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> Option<AnyElement> {
    let m = root.modal.clone()?;
    let (vw, vh) = root.viewport;
    Some(match m {
        Modal::DeleteSvc(st) => render_delete(root, pal, owner, st, cx),
        Modal::Config(st) => render_config(root, pal, owner, window, cx, st, vh),
        Modal::NewConfig(st) => render_new_config(root, pal, owner, window, cx, st),
        Modal::Version(st) => render_version(root, pal, owner, st, (vw * 0.9).min(940.0), (vh * 0.86).min(700.0)),
        Modal::SelfUpdate(st) => render_self_update(root, pal, owner, &st, (vw * 0.88).min(700.0), (vh * 0.82).min(620.0)),
        Modal::Check => render_check(root, pal, owner, (vw * 0.88).min(680.0), (vh * 0.84).min(660.0)),
        Modal::History(st) => render_history(root, pal, owner, st, (vw * 0.92).min(980.0), (vh * 0.88).min(720.0)),
        Modal::Release(st) => render_release(root, pal, owner, st, vh),
        Modal::Notes => render_notes(root, pal, owner, (vw * 0.88).min(740.0), (vh * 0.86).min(680.0)),
        Modal::Quit => render_quit(root, pal, owner),
        Modal::PickSchema => crate::svc_modal::render_pick_schema(root, pal, owner, window, cx, (vw * 0.92).min(880.0), (vh * 0.88).min(700.0)),
        Modal::Svc(st) => {
            let inner = crate::svc_modal::render(root, pal, owner, window, cx, st, (vw * 0.92).min(980.0), (vh * 0.9).min(780.0));
            let closing = root.svc_closing;
            if tokens::anim_enabled() {
                let epoch = root.svc_epoch;
                let key = SharedString::from(format!("svc-modal-{epoch}-{}", if closing { "out" } else { "in" }));
                let dur = if closing { 160 } else { 220 };
                div()
                    .absolute()
                    .inset_0()
                    .child(inner)
                    .with_animation(
                        key,
                        Animation::new(Duration::from_millis(dur)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                        move |el, delta| {
                            if closing {
                                // 关闭：先保持完全不透明并快速下滑，最后 1/3 进程才淡出，
                                // 避免整张弹窗一上来就半透明透出背后的侧栏/控制台产生重影。
                                let ft = ((delta - 0.68) / 0.32).clamp(0.0, 1.0);
                                let op = 1.0 - ft * ft * (3.0 - 2.0 * ft);
                                el.opacity(op).top(px(12.0 * delta))
                            } else {
                                // 打开：保持完全不透明，只做轻微上移，避免透出背后的侧栏/控制台。
                                el.opacity(1.0).top(px(12.0 * (1.0 - delta)))
                            }
                        },
                    )
                    .into_any_element()
            } else {
                inner
            }
        }
    })
}

fn base_modal_close(pal: &Palette, buttons: Vec<AnyElement>) -> AnyElement {
    uf::modal_foot(pal, buttons)
}

// =========================================================================
// 删除服务
// =========================================================================
fn render_delete(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, st: DeleteSvcState, _cx: &mut Context<Root>) -> AnyElement {
    let def = root.defs.iter().find(|d| d.id == st.id);
    let name = def.map(|d| d.name.clone()).unwrap_or_else(|| st.id.clone());
    let icon = def.map(|d| d.icon.clone()).unwrap_or_else(|| "cube".into());
    let logo = def.and_then(|d| root.logo_path(&d.id, d));
    let accent = def.map(|d| rail::svc_accent_ov(pal, d, drawer::find_ov(&root.overrides, &st.id))).unwrap_or(pal.p);

    let head = uf::modal_head(pal, ail_core::i18n::tr("删除服务"), ail_core::i18n::tr("此操作不可撤销"), "m-del-close", owner);
    let body = div()
        .px(px(24.0))
        .py(px(16.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .p(px(12.0))
                .mb(px(14.0))
                .radius(tokens::R_M)
                .bg(pal.surface_2)
                .border_1()
                .border_color(pal.outline_var)
                .child(uf::svc_glyph(pal, logo.as_deref(), &icon, 44.0, 24.0, accent))
                .child(
                    div()
                        .child(div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                        .child(div().font_family(tokens::MONO).text_size(px(11.5)).text_color(pal.on_surface_dim).child(st.id.clone())),
                ),
        )
        .child(uf::alert(
            pal,
            "err",
            ail_core::i18n::tr("将会停止并删除这个服务"),
            &ail_core::tf!("删除 config\\services\\{}.json 中的服务定义，同时清理该服务的参数覆盖（overrides）与图标缓存。不会删除程序本体、日志历史和配置文件夹里的其它服务。其它服务不受影响。", st.id),
        ));

    let sid = st.id.clone();
    let name2 = name.clone();
    let busy = st.busy;
    let ow = owner.clone();
    let foot = base_modal_close(
        pal,
        vec![
            widgets::btn_id(pal, "m-del-cancel", BtnKind::Outlined, None, ail_core::i18n::tr("取消"), false, !busy, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
            })
            .into_any_element(),
            widgets::btn_id(
                pal,
                "m-del-confirm",
                BtnKind::DangerFilled,
                Some("trash"),
                if busy { ail_core::i18n::tr("正在删除…") } else { ail_core::i18n::tr("确认删除") },
                false,
                !busy,
                move |_ev, _w, cx| {
                    let sid_c = sid.clone();
                    let name_c = name2.clone();
                    ow.update(cx, move |r, rcx| {
                        let _ = r.runner.stop(&sid_c);
                        match svcgen::delete_service(&sid_c, &r.paths) {
                            Ok(msg) => {
                                r.logo_svc.invalidate(&sid_c);
                                r.reload_services(rcx);
                                r.close_modal(rcx);
                                r.toast(if msg.is_empty() { ail_core::tf!("已删除服务 {name_c}") } else { msg }, ToastLevel::Ok, rcx);
                            }
                            Err(e) => {
                                r.close_modal(rcx);
                                r.toast(ail_core::tf!("删除失败：{e}"), ToastLevel::Error, rcx);
                            }
                        }
                    })
                    .ok();
                },
            )
            .into_any_element(),
        ],
    );
    uf::modal_shell(pal, "m-del", 500.0, 360.0, head, body.into_any_element(), Some(foot), owner.clone())
}

// =========================================================================
// 配置 JSON 弹窗
// =========================================================================
fn render_config(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    st: ConfigModalState,
    vh: f32,
) -> AnyElement {
    let Some(def) = root.defs.iter().find(|d| d.id == st.svc_id).cloned() else {
        return uf::modal_shell(
            pal, "m-cfg", 480.0, 200.0,
            uf::modal_head(pal, ail_core::i18n::tr("配置文件"), ail_core::i18n::tr("服务不存在"), "m-cfg-close", owner),
            div().px(px(24.0)).child(ail_core::i18n::tr("该服务已被删除")).into_any_element(),
            None, owner.clone(),
        );
    };
    let ov_c = drawer::find_ov(&root.overrides, &st.svc_id).cloned();
    let ov = ov_c.as_ref();
    let cfs = svcgen::merged_config_files(&def, ov);
    let cur_cf = cfs.iter().find(|c| c.key == st.key).or_else(|| cfs.first()).cloned();
    let modal_w = (root.viewport.0 * 0.92).min(980.0);
    let modal_h = (vh * 0.9).min(760.0);
    let area_h = (modal_h - 300.0).clamp(220.0, 600.0);

    let mut body = div()
        .px(px(24.0))
        .py(px(12.0))
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .flex_1();

    // 配置胶囊切换条 + 新增按钮
    let mut tabs = div().flex().flex_wrap().items_center().gap(px(6.0)).mb(px(10.0));
    for (i, cf) in cfs.iter().enumerate() {
        let active = cur_cf.as_ref().map(|c| c.key.as_str()) == Some(cf.key.as_str());
        let sid = st.svc_id.clone();
        let k = cf.key.clone();
        let ow = owner.clone();
        tabs = tabs.child(
            div()
                .id(SharedString::from(format!("m-cfg-tab-{i}")))
                .px(px(12.0))
                .py(px(6.0))
                .radius(tokens::R_FULL)
                .cursor_pointer()
                .text_size(px(12.0))
                .bg(if active { pal.p } else { pal.surface_2 })
                .text_color(if active { pal.on_p } else { pal.on_surface_var })
                .border_1()
                .border_color(if active { pal.p } else { pal.outline_var })
                .on_click(move |_ev, w, cx| {
                    ow.update(cx, |r, rcx| r.switch_config_tab(&sid, &k, w, rcx)).ok();
                })
                .child(cf.label.clone()),
        );
    }
    {
        let sid = st.svc_id.clone();
        let ow = owner.clone();
        tabs = tabs.child(widgets::btn_id(pal, "m-cfg-new", BtnKind::Outlined, Some("plus"), ail_core::i18n::tr("新增配置"), true, true, move |_ev, _w, cx| {
            ow.update(cx, |r, rcx| {
                r.modal = Some(Modal::NewConfig(NewConfigModalState::new(&sid)));
                rcx.notify();
            })
            .ok();
        }));
    }
    body = body.child(tabs);

    let is_extra = cur_cf.as_ref().map(|cf| {
        ov.and_then(|o| o.extra_config_files.as_ref())
            .map(|l| l.iter().any(|c| c.key == cf.key))
            .unwrap_or(false)
    }).unwrap_or(false);
    let tab = st.tab;
    let has_schema = st.schema.is_some();
    let mut raw_area_for_save = root.areas.get("cfg:text").cloned();

    if let Some(cf) = &cur_cf {
        // 文件路径：占满整行、不截断，长路径按分隔符换行显示。
        let full_path = ail_core::command::normalize_win_path(&cf.path);
        let path_text = ail_core::command::breakable_path(&full_path);
        body = body.child(
            div()
                .w_full()
                .mb(px(4.0))
                .font_family(tokens::MONO)
                .text_size(px(11.5))
                .text_color(pal.p)
                .child(path_text),
        );
        let reveal_cb = {
            let p = full_path.clone();
            let ow = owner.clone();
            move |_ev: &arc_gpui::gpui_kit::ClickEvent, _w: &mut Window, cx: &mut App| {
                ow.update(cx, |r, rcx| r.reveal(&p, rcx)).ok();
            }
        };
        let actions_row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(10.0))
            .mb(px(6.0))
            .child(widgets::btn_id(pal, "m-cfg-reveal", BtnKind::Text, Some("folder"), ail_core::i18n::tr("定位文件"), true, true, reveal_cb))
            .child(widgets::btn_id(pal, "m-cfg-reload-file", BtnKind::Text, Some("refresh"), ail_core::i18n::tr("重新读取磁盘文件"), true, !st.busy, {
                let sid = st.svc_id.clone();
                let key = st.key.clone();
                let ow = owner.clone();
                move |_ev, w, cx| {
                    ow.update(cx, |r, rcx| r.open_config_modal(&sid, &key, w, rcx)).ok();
                }
            }));
        body = body.child(actions_row);

        if let Some(desc) = &cf.desc {
            body = body.child(div().mb(px(6.0)).child(uf::desc_text(pal, desc)));
        }

        // 校验规则文件也占满整行并完整换行展示，不再用会截断的徽章。
        if let Some(sch) = &cf.schema {
            let sch_path = ail_core::command::normalize_win_path(sch);
            body = body.child(
                div()
                    .w_full()
                    .mb(px(6.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(div().flex_none().child(uf::badge(pal, ail_core::i18n::tr("校验规则文件"), false, pal.on_surface_dim)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family(tokens::MONO)
                            .text_size(px(11.0))
                            .text_color(pal.on_surface_dim)
                            .child(ail_core::command::breakable_path(&sch_path)),
                    ),
            );
        }
        let mut meta = div().w_full().mb(px(8.0)).flex().flex_wrap().items_center().gap(px(10.0));
        if let Some(v) = &cf.validate {
            if !v.is_empty() {
                meta = meta.child(uf::badge(pal, &ail_core::tf!("保存前自动校验 {} 条规则", v.len()), false, pal.p));
            }
        }
        if has_schema {
            meta = meta.child(uf::badge(pal, ail_core::i18n::tr("中文说明 + 全部参数 + 分区折叠"), true, pal.on_surface_dim));
        }
        body = body.child(meta);

        // 模式切换（表单 / 源码）与搜索
        if has_schema {
            let mut bar = div().w_full().flex().items_center().gap(px(8.0)).mb(px(8.0));
            for (view, label, id) in [
                (ConfigView::Form, ail_core::i18n::tr("表单"), "m-cfg-view-form"),
                (ConfigView::Source, ail_core::i18n::tr("源码"), "m-cfg-view-source"),
            ] {
                let active = tab == view;
                let ow = owner.clone();
                bar = bar.child(widgets::btn_id(
                    pal,
                    id,
                    if active { BtnKind::Tonal } else { BtnKind::Outlined },
                    Some("tune"),
                    label,
                    true,
                    true,
                    move |_ev, w, cx| {
                        ow.update(cx, |r, rcx| r.switch_config_view(view, w, rcx)).ok();
                    },
                ));
            }
            if tab == ConfigView::Form && st.parse_error.is_none() {
                let search_ent = uf::input_ent(root, "cfg:search", window, cx, "", ail_core::i18n::tr("搜索参数名 / 中文含义…"), false);
                bar = bar.child(div().flex_1()).child(
                    div()
                        .w(px(300.0))
                        .flex_none()
                        .child(uf::render_input(pal, &search_ent, true, 34.0, true)),
                );
            }
            body = body.child(bar);
        } else {
            body = body.child(div().w_full().mb(px(8.0)).child(uf::badge(pal, ail_core::i18n::tr("JSON 源码模式（该配置没有可用 Schema）"), true, pal.on_surface_dim)));
        }

        if st.confirm_delete {
            let kind = if is_extra { ail_core::i18n::tr("新增配置") } else { ail_core::i18n::tr("模板预置配置") };
            body = body.child(div().mb(px(8.0)).child(uf::alert(
                pal,
                "err",
                &ail_core::tf!("再次点击「确认删除」将永久删除这个{kind}（{}）", st.key),
                ail_core::i18n::tr("会删除这个配置项在当前服务实例里的记录，并删除磁盘上的 JSON 与同名 .bak.json；服务模板本身和其他实例不受影响。"),
            )));
        }

        // 主编辑区：表单或源码
        if tab == ConfigView::Form && has_schema {
            if let Some(err) = &st.parse_error {
                body = body.child(uf::alert(pal, "err", ail_core::i18n::tr("当前配置不是合法 JSON，无法用表单编辑"), &ail_core::tf!("{err}；请切换到「源码」修正后再切回表单。")));
            } else {
                body = body.child(config_form::render_form(root, pal, owner, window, cx, &st));
            }
        } else {
            let ent = uf::area_ent(root, "cfg:text", window, cx, "", "{\n  \n}");
            raw_area_for_save = Some(ent.clone());
            body = body.child(uf::render_area(pal, &ent, area_h, true));
        }

        if let Some((lvl, msg)) = &st.status {
            let (t, d) = msg.split_once('\n').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_else(|| (msg.clone(), String::new()));
            body = body.child(
                div().mt(px(8.0)).child(match lvl.as_str() {
                    "ok" => uf::alert(pal, "ok", &t, &d),
                    "busy" => uf::alert(pal, "info", &t, &d),
                    _ => uf::alert(pal, "err", &t, &d),
                }),
            );
        }
    } else {
        body = body.child(uf::alert(pal, "info", ail_core::i18n::tr("该服务没有声明配置文件"), ail_core::i18n::tr("可点击上方「新增配置」在第一个配置目录下创建 JSON。")));
    }

    let save_cb = {
        let ow = owner.clone();
        move |_ev: &arc_gpui::gpui_kit::ClickEvent, _w: &mut Window, cx: &mut App| {
            match tab {
                ConfigView::Form => {
                    ow.update(cx, |r, rcx| r.save_config_form(rcx)).ok();
                }
                ConfigView::Source => {
                    if let Some(a) = &raw_area_for_save {
                        let raw = a.read(cx).value().to_string();
                        ow.update(cx, |r, rcx| r.save_config_now(raw, rcx)).ok();
                    }
                }
            }
        }
    };
    let mut foot_btns: Vec<AnyElement> = Vec::new();
    if cur_cf.is_some() {
        // 所有配置文件都可删除（模板预置如 qwen4 / glimmer 与用户新增走同一套二次确认逻辑）。
        let armed = st.confirm_delete;
        let sid = st.svc_id.clone();
        let key = st.key.clone();
        let ow = owner.clone();
        foot_btns.push(widgets::btn_id(
            pal,
            "m-cfg-del",
            if armed { BtnKind::DangerFilled } else { BtnKind::Danger },
            Some("trash"),
            if armed { ail_core::i18n::tr("确认删除（再点一次）") } else { ail_core::i18n::tr("删除配置") },
            true,
            !st.busy,
            move |_ev, w, cx| {
                ow.update(cx, |r, rcx| {
                    let run = if let Some(Modal::Config(s)) = r.modal.as_mut() {
                        if s.confirm_delete {
                            true
                        } else {
                            s.confirm_delete = true;
                            s.status = Some(("err".into(), ail_core::tf!("将删除配置 {key} 及其磁盘文件（.bak.json 一并清理），再次点击「确认删除」执行。")));
                            false
                        }
                    } else {
                        false
                    };
                    if run {
                        r.delete_config_item(&sid, &key, w, rcx);
                    } else {
                        rcx.notify();
                    }
                })
                .ok();
            },
        ).into_any_element());
    }
    foot_btns.push(widgets::btn_id(pal, "m-cfg-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, !st.busy, {
        let ow = owner.clone();
        move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
    }).into_any_element());
    foot_btns.push(widgets::btn_id(pal, "m-cfg-save-btn", BtnKind::Filled, Some("check"), if st.busy { ail_core::i18n::tr("正在保存…") } else if tab == ConfigView::Form { ail_core::i18n::tr("校验并保存") } else { ail_core::i18n::tr("保存") }, false, !st.busy, save_cb).into_any_element());
    let foot = uf::modal_foot(pal, foot_btns);
    uf::modal_shell(
        pal,
        "m-cfg",
        modal_w,
        modal_h,
        uf::modal_head(
            pal,
            &cur_cf.as_ref().map(|c| ail_core::tf!("配置 · {}", c.label)).unwrap_or_else(|| ail_core::i18n::tr("配置文件").into()),
            &ail_core::tf!("{} · 写入前会先备份原文件为 .bak.json", def.name),
            "m-cfg-close",
            owner,
        ),
        body.into_any_element(),
        Some(foot),
        owner.clone(),
    )
}

// =========================================================================
// 新增配置弹窗
// =========================================================================
fn render_new_config(
    root: &mut Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    window: &mut Window,
    cx: &mut Context<Root>,
    st: NewConfigModalState,
) -> AnyElement {
    let Some(def) = root.defs.iter().find(|d| d.id == st.svc_id).cloned() else {
        return uf::modal_shell(pal, "m-ncfg", 460.0, 200.0, uf::modal_head(pal, ail_core::i18n::tr("新增配置"), "", "nc-close", owner), div().into_any_element(), None, owner.clone());
    };
    let ov = drawer::find_ov(&root.overrides, &st.svc_id);
    let cfs = svcgen::merged_config_files(&def, ov);
    let key_ent = uf::input_ent(root, "nc:key", window, cx, "", ail_core::i18n::tr("例如 production（只填名称，不带 .json）"), false);
    let label_ent = uf::input_ent(root, "nc:label", window, cx, "", ail_core::i18n::tr("显示名称，如 生产环境配置（可留空用名称）"), false);
    let key_v = uf::val_of(root, cx, "nc:key");
    let label_v = uf::val_of(root, cx, "nc:label");

    let mut copy_row = div().flex().flex_wrap().gap(px(6.0)).mt(px(6.0));
    let mut choices: Vec<(String, String)> = vec![("".into(), ail_core::i18n::tr("空白配置 {}").into())];
    for c in &cfs {
        choices.push((c.key.clone(), c.label.clone()));
    }
    for (i, (val, label)) in choices.into_iter().enumerate() {
        let active = st.copy_from == val;
        let val_c = val.clone();
        let ow = owner.clone();
        copy_row = copy_row.child(
            div()
                .id(SharedString::from(format!("nc-copy-{i}")))
                .px(px(10.0))
                .py(px(5.0))
                .radius(tokens::R_FULL)
                .cursor_pointer()
                .text_size(px(11.5))
                .bg(if active { pal.p_c } else { pal.surface_2 })
                .text_color(if active { pal.on_p_c } else { pal.on_surface_var })
                .on_click(move |_ev, _w, cx| {
                    let vc = val_c.clone();
                    ow.update(cx, |r, rcx| {
                        if let Some(Modal::NewConfig(s)) = r.modal.as_mut() {
                            s.copy_from = vc;
                        }
                        rcx.notify();
                    })
                    .ok();
                })
                .child(label),
        );
    }

    let tpl_dir = cfs.first().map(|c| {
        Path::new(&ail_core::command::expand_env_vars(&c.path)).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
    }).unwrap_or_default();

    let body = div()
        .px(px(24.0))
        .py(px(14.0))
        .child(uf::field_block(pal, ail_core::i18n::tr("配置名称"), vec![uf::arg_badge(pal, "key.json")], None, uf::render_input(pal, &key_ent, true, 36.0, true), Some(ail_core::tf!("将创建到目录：{tpl_dir}"))))
        .child(uf::field_block(pal, ail_core::i18n::tr("显示名称"), vec![uf::arg_badge(pal, "label")], None, uf::render_input(pal, &label_ent, false, 36.0, true), None))
        .child(
            div()
                .child(uf::label_row(pal, ail_core::i18n::tr("初始内容"), vec![uf::badge(pal, ail_core::i18n::tr("复制自"), false, pal.p)], None))
                .child(copy_row),
        )
        .child(div().mt(px(10.0)).child(uf::desc_text(pal, ail_core::i18n::tr("新增后会出现在「配置文件」列表中，可编辑或删除。服务自带的配置写在服务定义里，可能正被启动参数使用，启动器不会改写或删除它们。"))));

    let copy_from = st.copy_from.clone();
    let foot = uf::modal_foot(
        pal,
        vec![
            widgets::btn_id(pal, "nc-cancel", BtnKind::Outlined, None, ail_core::i18n::tr("取消"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
            })
            .into_any_element(),
            widgets::btn_id(pal, "nc-ok", BtnKind::Filled, Some("plus"), ail_core::i18n::tr("创建配置"), false, true, {
                let ow = owner.clone();
                let key_v = key_v.clone();
                let label_v = label_v.clone();
                move |_ev, _w, cx| {
                    let (k, l) = (key_v.clone(), label_v.clone());
                    ow.update(cx, |r, rcx| r.create_config_now(k, l, copy_from.clone(), rcx)).ok();
                }
            })
            .into_any_element(),
        ],
    );
    uf::modal_shell(pal, "m-ncfg", 540.0, 470.0, uf::modal_head(pal, ail_core::i18n::tr("新增配置"), &ail_core::tf!("{} · 新建一个独立 JSON 配置文件", def.name), "nc-close", owner), body.into_any_element(), Some(foot), owner.clone())
}

use std::path::Path;

// =========================================================================
// 版本与更新弹窗
// =========================================================================
fn render_version(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, st: VersionModalState, w: f32, h: f32) -> AnyElement {
    let Some(def) = root.defs.iter().find(|d| d.id == st.svc_id).cloned() else {
        return uf::modal_shell(pal, "m-ver", 480.0, 200.0, uf::modal_head(pal, ail_core::i18n::tr("版本与更新"), ail_core::i18n::tr("服务不存在"), "v-close", owner), div().into_any_element(), None, owner.clone());
    };
    let u = root.update_mgr.get(&def.id);
    let selected_tag = st.sel_tag.clone().or_else(|| u.latest_tag.clone()).or_else(|| u.releases.first().map(|r| r.tag.clone()));
    let sel_rel = selected_tag.as_ref().and_then(|t| u.releases.iter().find(|r| r.tag == *t)).or_else(|| u.releases.first());

    let cur_s = u.current.clone().unwrap_or_else(|| ail_core::i18n::tr("未识别").into());
    let lat_s = u.latest.clone().unwrap_or_else(|| "—".into());
    let status_pill = if u.checking {
        widgets::pill(pal, ail_core::i18n::tr("检查中…"), pal.p, pal.p_c, 11.5).into_any_element()
    } else if u.installing {
        widgets::pill(pal, ail_core::i18n::tr("正在安装"), pal.warn, tokens::mix(pal.warn, pal.surface, 18.0), 11.5).into_any_element()
    } else if u.available {
        widgets::pill(pal, ail_core::i18n::tr("有可用更新"), tokens::c(0xFF8A65), tokens::alpha(tokens::c(0xFF8A65), 0.14), 11.5).into_any_element()
    } else if u.checked {
        widgets::pill(pal, ail_core::i18n::tr("已是最新"), pal.ok, tokens::alpha(pal.ok, 0.14), 11.5).into_any_element()
    } else {
        widgets::pill(pal, ail_core::i18n::tr("尚未检查"), pal.on_surface_dim, pal.surface_2, 11.5).into_any_element()
    };

    let head = uf::modal_head(pal, ail_core::i18n::tr("版本与更新"), &format!("{} · {}", def.name, u.source.as_deref().unwrap_or(u.kind.as_deref().unwrap_or(ail_core::i18n::tr("未配置更新源")))), "v-close", owner);

    // 左列 releases
    let mut left = div()
        .id("m-ver-rel-list")
        .w(px(248.0))
        .flex_none()
        .h_full()
        .overflow_y_scrollbar()
        .pr(px(10.0))
        .flex()
        .flex_col()
        .gap(px(5.0));

    let needs_deploy = ail_core::deploy::needs_deploy(&def, &root.paths);
    if needs_deploy {
        left = left.child(
            div()
                .mb(px(4.0))
                .p(px(10.0))
                .radius(tokens::R_M)
                .bg(tokens::mix(pal.p, pal.surface, 12.0))
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(pal.on_surface_var)
                .child(ail_core::tf!(
                    "本机尚未部署：点击底部「安装」会自动克隆到 data\\apps\\{}，按模板释放内置资源、执行准备命令并回填路径与参数。",
                    def.deploy.as_ref().and_then(|d| d.dir.clone()).unwrap_or_else(|| def.id.clone())
                )),
        );
    }

    if u.releases.is_empty() {
        left = left.child(
            div()
                .p(px(12.0))
                .radius(tokens::R_M)
                .bg(pal.surface_2)
                .text_size(px(12.0))
                .text_color(pal.on_surface_dim)
                .child(if u.kind.as_deref() == Some("none") || u.kind.is_none() {
                    ail_core::i18n::tr("该服务未配置在线更新源（update.kind 为 none）。").to_string()
                } else if u.checking {
                    ail_core::i18n::tr("正在获取版本列表，请稍候…").to_string()
                } else {
                    u.error.clone().unwrap_or_else(|| ail_core::i18n::tr("尚未拉取到版本列表，点底部「检查更新」。").into())
                }),
        );
    } else {
        let is_commits = u.kind.as_deref() == Some("github-commits");
        for (i, r) in u.releases.iter().enumerate().take(120) {
            let commit_title = if is_commits { r.name.clone().unwrap_or_default() } else { String::new() };
            let is_sel = selected_tag.as_deref() == Some(r.tag.as_str());
            let is_cur = u
                .current
                .as_deref()
                .map(|c| ail_core::updates::releases_equal(u.kind.as_deref(), c, &r.version))
                .unwrap_or(false);
            let tag_c = r.tag.clone();
            let ow = owner.clone();
            left = left.child(
                div()
                    .id(SharedString::from(format!("m-ver-item-{i}")))
                    .w_full()
                    .p(px(10.0))
                    .radius(tokens::R_S)
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_sel { pal.p } else { tokens::transparent() })
                    .bg(if is_sel { pal.p_c } else { pal.surface_2 })
                    .on_click(move |_ev, _w, cx| {
                        let tc = tag_c.clone();
                        ow.update(cx, |r, rcx| {
                            if let Some(Modal::Version(vs)) = r.modal.as_mut() {
                                vs.sel_tag = Some(tc);
                            }
                            rcx.notify();
                        })
                        .ok();
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .font_family(tokens::MONO)
                                    .text_size(px(12.5))
                                    .font_weight(if is_sel { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                    .text_color(if is_sel { pal.on_p_c } else { pal.on_surface })
                                    .truncate()
                                    .child(if is_commits { r.version.clone() } else { r.tag.clone() }),
                            )
                            .child(if is_cur {
                                widgets::pill(pal, ail_core::i18n::tr("当前"), pal.ok, tokens::alpha(pal.ok, 0.14), 10.0).into_any_element()
                            } else if i == 0 && !r.prerelease {
                                widgets::pill(pal, ail_core::i18n::tr("最新"), pal.p, pal.surface_2, 10.0).into_any_element()
                            } else {
                                div().into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .text_size(px(10.5))
                            .text_color(pal.on_surface_dim)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(r.date.clone().unwrap_or_default())
                                    .child(if r.prerelease { widgets::pill(pal, ail_core::i18n::tr("预发布"), pal.warn, tokens::alpha(pal.warn, 0.14), 9.5).into_any_element() } else { div().into_any_element() }),
                            )
                            .child(if commit_title.is_empty() { div().into_any_element() } else { div().truncate().child(commit_title.clone()).into_any_element() }),
                    ),
            );
        }
    }

    // 右列：详情与发布说明
    let mut right = div().flex_1().min_w(px(0.0)).h_full().flex().flex_col();
    let ver_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .child(ail_core::tf!("当前：{cur_s}")),
                        )
                        .child(icons::icon("chevron", 16.0, pal.on_surface_dim))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if u.available { pal.p } else { pal.on_surface })
                                .child(ail_core::tf!("最新：{lat_s}")),
                        ),
                )
                .child(
                    div()
                        .mt(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_pill)
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.on_surface_dim)
                                .child(u.source.clone().unwrap_or_else(|| "GitHub Releases".into())),
                        ),
                ),
        );

    right = right.child(ver_row);

    // 进度卡
    let prog = root.update_mgr.progress(&def.id);
    if u.installing {
        let p = prog.clone();
        let pct = p.as_ref().map(|p| p.percent.clamp(0, 100)).unwrap_or(0);
        let msg = p.as_ref().map(|p| format!("{}（{} · {}%）", p.message, p.phase, p.percent)).unwrap_or_else(|| ail_core::i18n::tr("正在准备安装…").into());
        right = right.child(
            div()
                .mt(px(14.0))
                .p(px(14.0))
                .radius(tokens::R_M)
                .bg(pal.surface_2)
                .border_1()
                .border_color(pal.outline_var)
                .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child(msg))
                .child(
                    div()
                        .mt(px(10.0))
                        .w_full()
                        .h(px(6.0))
                        .radius(tokens::R_FULL)
                        .bg(pal.surface_3)
                        .child(div().w(arc_gpui::gpui_kit::Length::Definite(arc_gpui::gpui_kit::DefiniteLength::Fraction(if pct > 0 { pct as f32 / 100.0 } else { 0.15 }))).h_full().radius(tokens::R_FULL).bg(pal.p)),
                ),
        );
    }

    let mut notes_scroll = div().id("m-ver-notes").w_full().min_w(px(0.0)).mt(px(14.0)).flex_1().min_h(px(0.0)).overflow_y_scrollbar();
    if let Some(r) = sel_rel {
        let mut card = div()
            .w_full()
            .min_w(px(0.0))
            .p(px(14.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(r.name.clone().unwrap_or_else(|| r.tag.clone())),
                    )
                    .child(
                        div()
                            .font_family(tokens::MONO)
                            .text_size(px(11.5))
                            .text_color(pal.on_surface_dim)
                            .child(r.tag.clone()),
                    ),
            );
        let mut meta_line = ail_core::tf!("版本 {}", r.version);
        if let Some(dt) = &r.date {
            meta_line.push_str(&format!(" · {dt}"));
        }
        if let Some(an) = &r.asset_name {
            meta_line.push_str(&format!(" · {}（{}）", an, if r.asset_size > 0 { fmt_bytes(r.asset_size as u64) } else { ail_core::i18n::tr("未知大小").into() }));
        }
        card = card.child(div().mt(px(4.0)).text_size(px(11.5)).text_color(pal.on_surface_dim).child(meta_line));
        if !r.prerelease && !u.available && !u.current.as_deref().map(|c| ail_core::updates::releases_equal(u.kind.as_deref(), c, &r.version)).unwrap_or(false) {
            card = card.child(div().mt(px(8.0)).text_size(px(11.5)).text_color(pal.warn).child(ail_core::i18n::tr("注意：选中的不是最新版本，安装旧版本后如需回到最新可再次安装最新版。")));
        }
        card = card.child(
            div()
                .mt(px(10.0))
                .pt(px(10.0))
                .border_t_1()
                .border_color(pal.outline_var)
                .child(uf::md_lite(pal, r.notes.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(ail_core::i18n::tr("该版本没有填写发布说明。")))),
        );
        notes_scroll = notes_scroll.child(card);
    } else {
        notes_scroll = notes_scroll.child(uf::desc_text(pal, ail_core::i18n::tr("点底部「检查更新」从 GitHub Releases / Tags 获取版本列表，选择任意版本查看发布说明并安装指定版本。")));
    }

    right = right.child(notes_scroll);

    // 选中要安装的 tag：若用户显式点了非 latest_tag 的版本则传 tag，否则 None（自动装最新）
    let explicit_tag = st.sel_tag.clone().filter(|t| Some(t) != u.latest_tag.as_ref());
    let deploy_busy = root.deploying.is_some();
    let install_label = if needs_deploy {
        if deploy_busy { ail_core::i18n::tr("正在部署…").into() } else { ail_core::i18n::tr("安装").to_string() }
    } else if u.installing {
        ail_core::i18n::tr("正在安装…").into()
    } else if let Some(rt) = &explicit_tag {
        ail_core::tf!("安装 {}", rt)
    } else if u.available {
        ail_core::tf!("更新到 {}", u.latest.clone().unwrap_or_default())
    } else {
        ail_core::i18n::tr("安装最新版本").to_string()
    };
    let install_enabled = if needs_deploy {
        !u.installing && !deploy_busy && ail_core::deploy::repo_of(&def).is_some()
    } else {
        !u.installing && (u.can_install || explicit_tag.is_some() || u.kind.as_deref() != Some("none") && u.kind.is_some()) && u.kind.as_deref() != Some("none")
    };

    let sid = def.id.clone();
    let releases_url = def.update.as_ref().and_then(|u| u.repo.as_ref()).map(|r| {
        if r.starts_with("http://") || r.starts_with("https://") { format!("{}/releases", r.trim_end_matches('/')) } else { format!("https://github.com/{r}/releases") }
    });

    let mut foot_btns: Vec<AnyElement> = Vec::new();
    if u.installing {
        let ow = owner.clone();
        foot_btns.push(widgets::btn_id(pal, "v-cancel-install", BtnKind::Danger, Some("close"), ail_core::i18n::tr("取消下载/安装"), false, true, move |_ev, _w, cx| {
            ow.update(cx, |r, rcx| {
                r.update_mgr.cancel_install();
                rcx.notify();
            })
            .ok();
        }).into_any_element());
    }
    if let Some(rurl) = releases_url {
        let ow = owner.clone();
        foot_btns.push(widgets::btn_id(pal, "v-open-releases", BtnKind::Text, Some("external"), ail_core::i18n::tr("Releases 页面"), false, true, move |_ev, _w, cx| {
            ow.update(cx, |r, rcx| r.open_web(&rurl, rcx)).ok();
        }).into_any_element());
    }
    foot_btns.push(widgets::btn_id(pal, "v-check", BtnKind::Outlined, Some("refresh"), if u.checking { ail_core::i18n::tr("检查中…") } else { ail_core::i18n::tr("检查更新") }, false, !u.checking, {
        let ow = owner.clone();
        move |_ev, _w, cx| {
            ow.update(cx, |r, rcx| {
                r.update_mgr.start_check(true, true);
                rcx.notify();
            })
            .ok();
        }
    }).into_any_element());
    foot_btns.push(widgets::btn_id(pal, "v-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, !u.installing, {
        let ow = owner.clone();
        move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
    }).into_any_element());
    foot_btns.push(widgets::btn_id(pal, "v-install-btn", BtnKind::Filled, Some("download"), install_label, false, install_enabled, {
        let ow = owner.clone();
        let sid = sid.clone();
        move |_ev, _w, cx| {
            let tag = explicit_tag.clone();
            ow.update(cx, |r, rcx| {
                if needs_deploy {
                    r.deploy_service_async(&sid, rcx);
                } else {
                    let mgr = r.update_mgr.clone();
                    mgr.install(&sid, tag);
                    rcx.notify();
                }
            })
            .ok();
        }
    }).into_any_element());

    let body = div()
        .flex_1()
        .min_h(px(0.0))
        .px(px(24.0))
        .py(px(14.0))
        .flex()
        .flex_row()
        .gap(px(16.0))
        .child(left)
        .child(right)
        .into_any_element();

    uf::modal_shell(pal, "m-ver", w, h, head, body, Some(uf::modal_foot(pal, foot_btns)), owner.clone())
}

// =========================================================================
// 检查更新进度弹窗
// =========================================================================
fn render_check(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, w: f32, h: f32) -> AnyElement {
    let cs = root.update_mgr.check_state();
    let head = uf::modal_head(pal, ail_core::i18n::tr("检查更新"), ail_core::i18n::tr("逐个检查已配置更新源的服务（GitHub Releases / Tags / PyPI）"), "chk-close", owner);

    let frac = if cs.total > 0 { cs.done as f32 / cs.total as f32 } else if cs.running { 0.0 } else { 1.0 };
    let mut body = div().px(px(24.0)).py(px(14.0)).flex_1().min_h(px(0.0)).flex().flex_col();
    body = body.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if cs.running { ail_core::tf!("正在检查… {}/{}", cs.done, cs.total) } else if cs.cancelled { ail_core::tf!("已中止（已完成 {}/{}）", cs.done, cs.total) } else { ail_core::tf!("检查完成：共 {} 项", cs.total) }),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(pal.p)
                    .child(ail_core::tf!("{} 个可更新", cs.items.iter().filter(|i| i.available).count())),
            ),
    );
    body = body.child(
        div()
            .mt(px(10.0))
            .mb(px(12.0))
            .w_full()
            .h(px(6.0))
            .radius(tokens::R_FULL)
            .bg(pal.surface_2)
            .child(div().w(arc_gpui::gpui_kit::Length::Definite(arc_gpui::gpui_kit::DefiniteLength::Fraction(frac))).h_full().radius(tokens::R_FULL).bg(pal.p)),
    );

    let mut list = div().id("chk-list").flex_1().min_h(px(0.0)).overflow_y_scrollbar().flex().flex_col().gap(px(6.0));
    for (i, item) in cs.items.iter().enumerate() {
        let def = root.defs.iter().find(|d| d.id == item.id);
        let name = def.map(|d| d.name.clone()).unwrap_or_else(|| item.id.clone());
        let icon = def.map(|d| d.icon.clone()).unwrap_or_else(|| "cube".into());
        let logo = def.and_then(|d| root.logo_path(&d.id, d));
        let (status_label, col) = match item.status.as_str() {
            "pending" => (ail_core::i18n::tr("等待检查").into(), pal.on_surface_dim),
            "checking" => (ail_core::i18n::tr("检查中…").into(), pal.p),
            "ok" => {
                if item.available {
                    (ail_core::tf!("可更新 → {}", item.latest.as_deref().unwrap_or("")), tokens::c(0xFF8A65))
                } else {
                    (ail_core::i18n::tr("已是最新").into(), pal.ok)
                }
            }
            "error" => (ail_core::i18n::tr("检查失败").into(), pal.err),
            "cancelled" => (ail_core::i18n::tr("已取消").into(), pal.on_surface_dim),
            s => (s.to_string(), pal.on_surface_dim),
        };
        let detail = item.error.clone().or_else(|| {
            item.current.as_ref().map(|c| ail_core::tf!("当前 {} → 最新 {}", c, item.latest.as_deref().unwrap_or("—")))
        }).unwrap_or_else(|| item.source.clone().unwrap_or_default());

        let sid = item.id.clone();
        let ow = owner.clone();
        list = list.child(
            div()
                .id(SharedString::from(format!("chk-item-{i}")))
                .w_full()
                .p(px(10.0))
                .radius(tokens::R_S)
                .bg(pal.surface_2)
                .border_1()
                .border_color(if item.available { tokens::alpha(tokens::c(0xFF8A65), 0.45) } else { pal.outline_var })
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .on_click(move |_ev, _w, cx| {
                    let id = sid.clone();
                    ow.update(cx, |r, rcx| r.open_version_modal(&id, rcx)).ok();
                })
                .child(uf::svc_glyph(pal, logo.as_deref(), &icon, 32.0, 18.0, pal.p))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child(name))
                        .child(div().text_size(px(11.0)).text_color(pal.on_surface_dim).truncate().child(detail)),
                )
                .child(widgets::pill(pal, status_label, col, tokens::alpha(col, 0.14), 10.5)),
        );
    }
    if cs.items.is_empty() {
        list = list.child(div().p(px(20.0)).text_color(pal.on_surface_dim).text_size(px(12.5)).child(ail_core::i18n::tr("正在准备检查列表…")));
    }
    body = body.child(list);

    let mut foot = vec![
        widgets::btn_id(pal, "chk-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
        })
        .into_any_element(),
    ];
    if cs.running {
        foot.insert(
            0,
            widgets::btn_id(pal, "chk-cancel-run", BtnKind::Danger, Some("close"), ail_core::i18n::tr("中止检查"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| {
                        r.update_mgr.cancel_check();
                        rcx.notify();
                    })
                    .ok();
                }
            })
            .into_any_element(),
        );
    } else {
        foot.insert(
            0,
            widgets::btn_id(pal, "chk-retry-all", BtnKind::Tonal, Some("refresh"), ail_core::i18n::tr("重新检查全部"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| {
                        r.update_mgr.start_check(true, true);
                        rcx.notify();
                    })
                    .ok();
                }
            })
            .into_any_element(),
        );
    }

    uf::modal_shell(pal, "m-check", w, h, head, body.into_any_element(), Some(uf::modal_foot(pal, foot)), owner.clone())
}

// =========================================================================
// 采样历史弹窗 + 详情
// =========================================================================
fn render_history(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, st: HistoryModalState, w: f32, h: f32) -> AnyElement {
    if st.detail_ts.is_some() {
        return render_history_detail(root, pal, owner, st, w, h);
    }

    let today = ail_core::history::today();
    let is_today = st.date == today;
    let head = uf::modal_head(pal, ail_core::i18n::tr("采样历史"), &ail_core::tf!("{} · 每 2 秒检查一次 · CPU/内存/显存/3D 达到阈值才记录", st.date), "hist-close", owner);

    let mut body = div().px(px(24.0)).py(px(12.0)).flex_1().min_h(px(0.0)).flex().flex_col();

    // 日期选择胶囊行
    let mut days_row = div().flex().flex_wrap().items_center().gap(px(6.0)).mb(px(10.0));
    {
        let active = st.date == today;
        let today_c = today.clone();
        days_row = days_row.child(pill_btn(pal, "hist-day-today", &ail_core::tf!("今天（{today_c}）"), active, move |r, cx| {
            r.modal = r.modal.take().map(|m| if let Modal::History(mut s) = m { s.reload_for(&r.history_store, Some(today_c.clone())); Modal::History(s) } else { m });
            cx.notify();
        }, owner));
    }
    for (i, d) in st.days.iter().enumerate().take(21) {
        if d.date == today { continue; }
        let active = st.date == d.date;
        let dstr = d.date.clone();
        days_row = days_row.child(pill_btn(pal, &format!("hist-day-{i}"), &format!("{} · {} KB", &d.date[5..], d.size_bytes / 1024), active, move |r, cx| {
            r.modal = r.modal.take().map(|m| if let Modal::History(mut s) = m { s.reload_for(&r.history_store, Some(dstr.clone())); Modal::History(s) } else { m });
            cx.notify();
        }, owner));
    }
    let owner_r = owner.clone();
    days_row = days_row.child(widgets::btn_id(pal, "hist-refresh", BtnKind::Outlined, Some("refresh"), ail_core::i18n::tr("刷新"), true, true, move |_ev, _w, cx| {
        owner_r.update(cx, |r, rcx| {
            if let Some(Modal::History(s)) = r.modal.as_mut() {
                s.reload_for(&r.history_store, None);
            }
            rcx.notify();
        }).ok();
    }));
    // 清空当天 / 全部（二次点击确认）
    let clear_day_label = if st.clear_day_arm { ail_core::i18n::tr("再点一次确认清空当天") } else { ail_core::i18n::tr("清空当天") };
    let clear_all_label = if st.clear_all_arm { ail_core::i18n::tr("再点一次确认清空全部") } else { ail_core::i18n::tr("清空全部") };
    let cur_day = st.date.clone();
    let ow_cd = owner.clone();
    let ow_ca = owner.clone();
    days_row = days_row.child(widgets::btn_id(pal, "hist-clear-day", if st.clear_day_arm { BtnKind::DangerFilled } else { BtnKind::Danger }, Some("trash"), clear_day_label, true, true, move |_ev, _w, cx| {
        ow_cd.update(cx, |r, rcx| {
            let mut do_clear = false;
            if let Some(Modal::History(s)) = r.modal.as_mut() {
                if s.clear_day_arm { do_clear = true; } else { s.clear_day_arm = true; }
            }
            if do_clear {
                r.history_store.clear_day(Some(&cur_day));
                if let Some(Modal::History(s)) = r.modal.as_mut() {
                    let cur = s.date.clone();
                    s.reload_for(&r.history_store, Some(cur));
                    s.detail_ts = None;
                }
                r.toast(ail_core::i18n::tr("已清空该天的采样记录"), ToastLevel::Ok, rcx);
            }
            rcx.notify();
        }).ok();
    }));
    days_row = days_row.child(widgets::btn_id(pal, "hist-clear-all", if st.clear_all_arm { BtnKind::DangerFilled } else { BtnKind::Danger }, Some("trash"), clear_all_label, true, true, move |_ev, _w, cx| {
        ow_ca.update(cx, |r, rcx| {
            let mut do_clear = false;
            if let Some(Modal::History(s)) = r.modal.as_mut() {
                if s.clear_all_arm { do_clear = true; } else { s.clear_all_arm = true; }
            }
            if do_clear {
                r.history_store.clear_all();
                if let Some(Modal::History(s)) = r.modal.as_mut() {
                    s.reload_for(&r.history_store, Some(ail_core::history::today()));
                    s.detail_ts = None;
                }
                r.toast(ail_core::i18n::tr("已清空全部采样历史"), ToastLevel::Ok, rcx);
            }
            rcx.notify();
        }).ok();
    }));
    body = body.child(days_row);

    // 只保留统计摘要，不画折线图（采样按阈值稀疏记录，更适合列表回看）
    let n = st.records.len();
    let max_cpu = st.records.iter().map(|r| r.cpu).fold(0.0f64, f64::max);
    let max_mem = st.records.iter().map(|r| r.mem_pct).fold(0.0f64, f64::max);
    let max_gpu = st.records.iter().map(|r| r.gpu.as_ref().map(|g| g.util).unwrap_or(0.0)).fold(0.0f64, f64::max);
    body = body.child(
        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .mb(px(10.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .text_size(px(11.5))
            .text_color(pal.on_surface_var)
            .child(ail_core::tf!("共 {n} 条采样 · CPU 峰值 {max_cpu:.1}% · 内存峰值 {max_mem:.1}% · 显卡峰值 {max_gpu:.1}%"))
            .child(div().flex_none().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("仅保留达到阈值的时刻"))),
    );

    if st.records.is_empty() {
        body = body.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(icons::icon("history", 34.0, pal.outline))
                .child(div().mt(px(10.0)).text_size(px(14.0)).font_weight(FontWeight::MEDIUM).child(ail_core::i18n::tr("这一天还没有采样记录")))
                .child(uf::desc_text(pal, if is_today { ail_core::i18n::tr("服务运行中且 CPU / 内存 / 显存 / GPU 3D 任意一项达到阈值（可在设置 → 日志与采样中调整）时，这里才会新增记录。") } else { ail_core::i18n::tr("当天没有记录或文件已被清理。") })),
        );
    } else {
        // 表头
        let th = |label: &str, w: f32| div().w(px(w)).flex_none().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface_dim).child(label.to_string());
        body = body.child(
            div()
                .px(px(12.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .child(th(ail_core::i18n::tr("时间"), 90.0))
                .child(th("CPU", 80.0))
                .child(th(ail_core::i18n::tr("内存"), 150.0))
                .child(th(ail_core::i18n::tr("显卡"), 150.0))
                .child(div().flex_1().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("运行中的服务（点击查看这一刻详情）"))),
        );
        let mut list = div().id("hist-list").flex_1().min_h(px(0.0)).overflow_y_scrollbar().flex().flex_col();
        for (i, rec) in st.records.iter().rev().take(st.shown).enumerate() {
            let ts = rec.ts;
            let tstr = fmt_ts_local(ts);
            let cpu = format!("{:.1}%", rec.cpu);
            let mem = format!("{} / {}（{:.0}%）", fmt_bytes(rec.mem_used), fmt_bytes(rec.mem_total), rec.mem_pct);
            let gpu = rec.gpu.as_ref().map(|g| ail_core::tf!("{:.0}% · 显存 {}", g.util, fmt_bytes(g.mem_used))).unwrap_or_else(|| "—".into());
            let svcs: Vec<String> = rec.services.iter().map(|s| s.name.clone()).collect();
            let svc_txt = if svcs.is_empty() { "—".to_string() } else if svcs.len() <= 3 { svcs.join("、") } else { ail_core::tf!("{} 等 {} 个服务", svcs[..3].join("、"), svcs.len()) };
            let ow = owner.clone();

            list = list.child(
                div()
                    .id(SharedString::from(format!("hist-row-{i}")))
                    .px(px(12.0))
                    .py(px(7.0))
                    .radius(tokens::R_S)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .hover(|s| s.bg(pal.surface_2))
                    .on_click(move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| {
                            if let Some(Modal::History(s)) = r.modal.as_mut() {
                                s.detail_ts = Some(ts);
                            }
                            rcx.notify();
                        }).ok();
                    })
                    .child(div().w(px(90.0)).flex_none().font_family(tokens::MONO).text_size(px(11.5)).child(tstr))
                    .child(div().w(px(80.0)).flex_none().text_size(px(12.0)).child(cpu))
                    .child(div().w(px(150.0)).flex_none().text_size(px(11.5)).child(mem))
                    .child(div().w(px(150.0)).flex_none().text_size(px(11.5)).child(gpu))
                    .child(div().flex_1().min_w(px(0.0)).truncate().text_size(px(11.5)).text_color(pal.on_surface_var).child(svc_txt)),
            );
        }
        body = body.child(list);
    }

    let more_btn: Option<AnyElement> = if n > st.shown {
        Some(widgets::btn_id(pal, "hist-more", BtnKind::Tonal, None, ail_core::tf!("显示更早的 200 条（剩 {} 条）", n - st.shown), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, rcx| {
                    if let Some(Modal::History(s)) = r.modal.as_mut() {
                        s.shown += 200;
                    }
                    rcx.notify();
                }).ok();
            }
        }).into_any_element())
    } else { None };

    let foot = div()
        .w_full()
        .px(px(24.0))
        .py(px(12.0))
        .border_t_1()
        .border_color(pal.outline_var)
        .flex()
        .items_center()
        .justify_between()
        .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).child(ail_core::tf!("共 {n} 条采样 · 当前显示 {} 条", st.shown.min(n))))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .when(more_btn.is_some(), |e| e.child(more_btn.unwrap()))
                .child(widgets::btn_id(pal, "hist-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, true, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
                })),
        );

    uf::modal_shell(pal, "m-hist", w, h, head, body.into_any_element(), Some(foot.into_any_element()), owner.clone())
}

fn render_history_detail(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, st: HistoryModalState, w: f32, h: f32) -> AnyElement {
    let rec = st.records.iter().find(|r| Some(r.ts) == st.detail_ts).cloned();
    let head = uf::modal_head(
        pal,
        ail_core::i18n::tr("采样详情"),
        &rec.as_ref().map(|r| ail_core::tf!("{} {} · 每 2 秒采样 · 快照只读", local_ymd_cn(r.ts), fmt_ts_local(r.ts))).unwrap_or_default(),
        "hist-det-close",
        owner,
    );

    let mut body = div().px(px(24.0)).py(px(14.0)).flex_1().min_h(px(0.0)).overflow_y_scrollbar();
    let mut tb = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .mb(px(12.0))
        .child(widgets::btn_id(pal, "hist-back", BtnKind::Outlined, Some("chevron"), ail_core::i18n::tr("返回历史"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, rcx| {
                    if let Some(Modal::History(s)) = r.modal.as_mut() {
                        s.detail_ts = None;
                    }
                    rcx.notify();
                }).ok();
            }
        }))
        .child(widgets::btn_id(pal, "hist-go-live", BtnKind::Tonal, Some("gauge"), ail_core::i18n::tr("查看实时监控"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, rcx| {
                    r.close_modal(rcx);
                    r.select("__overview");
                })
                .ok();
            }
        }));

    let mut top = div().flex().flex_col().mb(px(14.0)).child(tb);
    if let Some(r) = &rec {
        let temp = |t: Option<f64>| t.map(|v| format!("{v:.1} °C")).unwrap_or_else(|| "—".into());
        let g = r.gpu.clone();
        let kv = |k: &str, v: String| div().w_full().flex().items_center().justify_between().py(px(3.0)).child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).child(k.to_string())).child(div().text_size(px(11.5)).child(v));

        let cpu_card = div()
            .flex_1()
            .p(px(14.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .child(div().flex().items_center().gap(px(6.0)).child(icons::icon("chip", 15.0, pal.p)).child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child("CPU")))
            .child(div().mt(px(6.0)).mb(px(6.0)).text_size(px(28.0)).font_weight(FontWeight::BOLD).child(format!("{:.1}%", r.cpu)))
            .child(kv(ail_core::i18n::tr("占用率"), format!("{:.1}%", r.cpu)));

        let mem_card = div()
            .flex_1()
            .p(px(14.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .child(div().flex().items_center().gap(px(6.0)).child(icons::icon("memory", 15.0, pal.p)).child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("内存"))))
            .child(div().mt(px(6.0)).mb(px(6.0)).text_size(px(28.0)).font_weight(FontWeight::BOLD).child(format!("{:.1}%", r.mem_pct)))
            .child(kv(ail_core::i18n::tr("已用 / 总量"), format!("{} / {}", fmt_bytes(r.mem_used), fmt_bytes(r.mem_total))));

        let mut gpu_card = div()
            .flex_1()
            .p(px(14.0))
            .radius(tokens::R_M)
            .bg(pal.surface_1)
            .border_1()
            .border_color(pal.outline_var)
            .child(div().flex().items_center().gap(px(6.0)).child(icons::icon("gpu", 15.0, pal.p)).child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("显卡"))));
        if let Some(g) = &g {
            gpu_card = gpu_card
                .child(div().mt(px(6.0)).mb(px(6.0)).text_size(px(28.0)).font_weight(FontWeight::BOLD).child(format!("{:.0}%", g.util)))
                .child(kv(ail_core::i18n::tr("利用率"), format!("{:.0}%", g.util)))
                .child(kv(ail_core::i18n::tr("显存"), format!("{} / {}", fmt_bytes(g.mem_used), fmt_bytes(g.mem_total))))
                .child(kv(ail_core::i18n::tr("共享显存"), format!("{} / {}", fmt_bytes(g.shared_used), fmt_bytes(g.shared_total))))
                .child(kv("3D", format!("{:.0}%", g.three_d)))
                .child(kv(ail_core::i18n::tr("温度"), temp(g.temp)));
            if let Some(p) = g.power {
                gpu_card = gpu_card.child(kv(ail_core::i18n::tr("功耗"), format!("{p:.1} W")));
            }
        } else {
            gpu_card = gpu_card
                .child(div().mt(px(6.0)).mb(px(6.0)).text_size(px(28.0)).font_weight(FontWeight::BOLD).child("—"))
                .child(kv(ail_core::i18n::tr("利用率"), "—".into()))
                .child(kv(ail_core::i18n::tr("显存"), "—".into()))
                .child(kv(ail_core::i18n::tr("共享显存"), "—".into()))
                .child(kv("3D", "—".into()))
                .child(kv(ail_core::i18n::tr("温度"), "—".into()));
        }

        top = top.child(div().flex().gap(px(12.0)).child(cpu_card).child(mem_card).child(gpu_card));

        // 运行中的服务表
        let sec1 = div().mt(px(16.0)).w_full().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("运行中的服务")))
                .child(
                    div().text_size(px(11.5)).text_color(pal.on_surface_dim).child(
                        if r.services.is_empty() { ail_core::i18n::tr("这条记录里没有服务在运行").to_string() } else { ail_core::tf!("{} 个服务在运行", r.services.len()) },
                    ),
                ),
        );
        let th_cell = |s: &str, w: f32| div().w(px(w)).flex_none().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface_dim).child(s.to_string());
        let mut svc_table = div().mt(px(8.0)).radius(tokens::R_M).bg(pal.surface_1).border_1().border_color(pal.outline_var).p(px(10.0)).child(
            div().flex().items_center().gap(px(8.0)).pb(px(6.0)).border_b_1().border_color(pal.outline_var)
                .child(th_cell(ail_core::i18n::tr("服务"), 200.0)).child(th_cell("CPU", 80.0)).child(th_cell(ail_core::i18n::tr("内存"), 110.0)).child(th_cell(ail_core::i18n::tr("显存"), 100.0)).child(th_cell(ail_core::i18n::tr("共享显存"), 110.0)).child(th_cell("3D", 70.0)).child(th_cell(ail_core::i18n::tr("跳转"), 100.0)),
        );
        if r.services.is_empty() {
            svc_table = svc_table.child(div().py(px(14.0)).text_size(px(12.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("无运行中的服务")));
        } else {
            for (i, s) in r.services.iter().enumerate() {
                let exists = root.defs.iter().any(|d| d.id == s.id);
                let sid = s.id.clone();
                svc_table = svc_table.child(
                    div()
                        .flex().items_center().py(px(5.0))
                        .child(div().w(px(200.0)).flex_none().truncate().text_size(px(12.0)).child(s.name.clone()))
                        .child(div().w(px(80.0)).flex_none().text_size(px(11.5)).child(format!("{:.1}%", s.cpu)))
                        .child(div().w(px(110.0)).flex_none().text_size(px(11.5)).child(fmt_bytes(s.mem)))
                        .child(div().w(px(100.0)).flex_none().text_size(px(11.5)).child(if s.gpu_mem > 0 { fmt_bytes(s.gpu_mem) } else { "—".into() }))
                        .child(div().w(px(110.0)).flex_none().text_size(px(11.5)).child(if s.gpu_shared > 0 { fmt_bytes(s.gpu_shared) } else { "—".into() }))
                        .child(div().w(px(70.0)).flex_none().text_size(px(11.5)).child(if s.gpu_3d > 0.0 { format!("{:.0}%", s.gpu_3d) } else { "—".into() }))
                        .child(div().w(px(100.0)).flex_none().child(if exists {
                            widgets::btn_id(pal, format!("hist-svc-go-{i}"), BtnKind::Tonal, None, ail_core::i18n::tr("查看服务"), true, true, {
                                let ow = owner.clone();
                                move |_ev, _w, cx| {
                                    let id = sid.clone();
                                    ow.update(cx, |r, rcx| {
                                        r.close_modal(rcx);
                                        r.select(&id);
                                    }).ok();
                                }
                            }).into_any_element()
                        } else {
                            div().text_size(px(11.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("配置已移除")).into_any_element()
                        })),
                );
            }
        }
        top = top.child(sec1).child(svc_table);

        // 占用靠前的进程表
        let sec2 = div().mt(px(16.0)).w_full().child(
            div()
                .flex().items_center().justify_between()
                .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("占用靠前的进程")))
                .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("按 CPU / 内存 / 显存取前几名（去重后最多 8 个）"))),
        );
        let mut p_table = div().mt(px(8.0)).radius(tokens::R_M).bg(pal.surface_1).border_1().border_color(pal.outline_var).p(px(10.0)).child(
            div().flex().items_center().gap(px(8.0)).pb(px(6.0)).border_b_1().border_color(pal.outline_var)
                .child(div().flex_1().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("进程")))
                .child(th_cell("CPU", 90.0)).child(th_cell(ail_core::i18n::tr("内存"), 110.0)).child(th_cell(ail_core::i18n::tr("显存"), 100.0)).child(th_cell("3D", 80.0)),
        );
        if r.top_procs.is_empty() {
            p_table = p_table.child(div().py(px(14.0)).text_size(px(12.0)).text_color(pal.on_surface_dim).child(ail_core::i18n::tr("这条记录没有进程明细")));
        } else {
            for p in &r.top_procs {
                p_table = p_table.child(
                    div().flex().items_center().gap(px(8.0)).py(px(5.0))
                        .child(
                            div().flex_1().min_w(px(0.0)).flex().items_center().gap(px(8.0))
                                .child(div().truncate().text_size(px(12.0)).child(p.name.clone()))
                                .child(div().font_family(tokens::MONO).text_size(px(10.5)).text_color(pal.on_surface_dim).child(format!("PID {}", p.pid))),
                        )
                        .child(div().w(px(90.0)).flex_none().text_size(px(11.5)).child(format!("{:.1}%", p.cpu)))
                        .child(div().w(px(110.0)).flex_none().text_size(px(11.5)).child(fmt_bytes(p.mem)))
                        .child(div().w(px(100.0)).flex_none().text_size(px(11.5)).child(if p.gpu_mem > 0 { fmt_bytes(p.gpu_mem) } else { "—".into() }))
                        .child(div().w(px(80.0)).flex_none().text_size(px(11.5)).child(if p.gpu_3d > 0.0 { format!("{:.0}%", p.gpu_3d) } else { "—".into() })),
                );
            }
        }
        top = top.child(sec2).child(p_table);
    } else {
        top = top.child(uf::alert(pal, "info", ail_core::i18n::tr("这条采样已不在内存中"), ail_core::i18n::tr("点击右上角关闭后重新打开采样历史。")));
    }
    body = body.child(top);

    let foot = base_modal_close(pal, vec![
        widgets::btn_id(pal, "hist-det-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
        }).into_any_element(),
    ]);
    uf::modal_shell(pal, "m-hist-det", w, h, head, body.into_any_element(), Some(foot), owner.clone())
}

fn local_ymd_cn(ts: u64) -> String {
    jobs::local_ymd(ts)
}

fn pill_btn<F>(pal: &Palette, id: &str, label: &str, active: bool, f: F, owner: &WeakEntity<Root>) -> AnyElement
where
    F: Fn(&mut Root, &mut Context<Root>) + 'static,
{
    let id_s = id.to_string();
    let _ = id_s;
    // 用索引无关的稳定 hash 生成元素 id
    let mut h: u64 = 0xcbf29ce484222325;
    for b in id.as_bytes() { h ^= *b as u64; h = h.wrapping_mul(0x100000001b3); }
    widgets::btn_id(pal, format!("pbtn-{h:x}"), if active { BtnKind::Tonal } else { BtnKind::Outlined }, None, label, true, true, {
        let ow = owner.clone();
        move |_ev, _w, cx| { ow.update(cx, |r, rcx| f(r, rcx)).ok(); }
    }).into_any_element()
}

fn legend_dot(col: Hsla, name: &str, val: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(div().w(px(8.0)).h(px(8.0)).radius(tokens::R_FULL).bg(col))
        .child(div().text_color(col).font_weight(FontWeight::SEMIBOLD).child(name.to_string()))
        .child(div().text_size(px(10.5)).text_color(col).child(val))
        .into_any_element()
}

fn hist_chart(pal: &Palette, cpu: Vec<f64>, mem: Vec<f64>, gpu: Vec<f64>) -> AnyElement {
    let grid = pal.outline_var;
    let (c1, c2, c3) = (pal.p, tokens::c(0x4FC3F7), tokens::c(0xFFB74D));
    let canvas_el = canvas(
        move |_b, _w, _cx| {},
        move |bounds: Bounds<arc_gpui::gpui_kit::Pixels>, _, window: &mut Window, _cx: &mut App| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            if w <= 2.0 || h <= 2.0 { return; }
            let pad_l = 6.0f32;
            let plot_w = (w - pad_l - 10.0).max(1.0);
            let pad_t = 6.0f32;
            let plot_h = (h - 20.0 - pad_t).max(1.0);
            for frac in [1.0f32, 0.5, 0.0] {
                let y = (y0 + pad_t + (1.0 - frac) * plot_h).round() + 0.5;
                let mut pb = PathBuilder::stroke(px(1.0));
                pb.move_to(point(px(x0 + pad_l), px(y)));
                pb.line_to(point(px(x0 + pad_l + plot_w), px(y)));
                if let Ok(p) = pb.build() {
                    window.paint_path(p, tokens::alpha(grid, if frac == 0.0 { 0.7 } else { 0.38 }));
                }
            }
            for (series, col) in [(cpu.clone(), c1), (mem.clone(), c2), (gpu.clone(), c3)] {
                if series.len() < 2 { continue; }
                let n = series.len();
                let mut pb = PathBuilder::stroke(px(1.6));
                for (i, v) in series.iter().enumerate() {
                    let x = x0 + pad_l + (i as f32 / (n - 1) as f32) * plot_w;
                    let y = y0 + pad_t + (1.0 - (v / 100.0).clamp(0.0, 1.0) as f32) * plot_h;
                    if i == 0 { pb.move_to(point(px(x), px(y))); } else { pb.line_to(point(px(x), px(y))); }
                }
                if let Ok(p) = pb.build() {
                    window.paint_path(p, col);
                }
            }
        },
    )
    .flex_1()
    .min_w(px(0.0))
    .h_full();
    div()
        .w_full()
        .flex_none()
        .h(px(140.0))
        .flex()
        .flex_row()
        .items_stretch()
        .child(
            div()
                .w(px(30.0))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .justify_between()
                .items_end()
                .pr(px(4.0))
                .pt(px(5.0))
                .pb(px(19.0))
                .text_size(px(9.5))
                .text_color(pal.on_surface_dim)
                .child(div().child("100"))
                .child(div().child("50"))
                .child(div().child("0")),
        )
        .child(canvas_el)
        .into_any_element()
}

// =========================================================================
// 释放内存弹窗
// =========================================================================
fn render_release(_root: &Root, pal: &Palette, owner: &WeakEntity<Root>, st: ReleaseModalState, vh: f32) -> AnyElement {
    let head = uf::modal_head(pal, ail_core::i18n::tr("释放内存"), ail_core::i18n::tr("选择一种释放方式 · 完成后显示实际释放了多少内存"), "rel-close", owner);
    let mut body = div()
        .id("rel-body")
        .px(px(24.0))
        .py(px(14.0))
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scrollbar()
        .flex()
        .flex_col();

    if st.busy {
        body = body.child(uf::alert(pal, "info", ail_core::i18n::tr("正在释放，请稍候…"), ail_core::i18n::tr("正在收缩进程工作集或结束选中的非关键进程，通常需要几秒。")));
    }

    let safe_card = div()
        .w_full()
        .mb(px(10.0))
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(pal.outline_var)
        .cursor_pointer()
        .when(!st.busy, |e| e.hover(|s| s.bg(pal.surface_2)))
        .id("rel-safe-card")
        .on_click({
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, rcx| r.start_release(false, rcx)).ok(); }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(icons::icon("refresh", 19.0, pal.ok))
                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("仅清理工作集")))
                .child(widgets::pill(pal, ail_core::i18n::tr("安全"), pal.ok, tokens::alpha(pal.ok, 0.14), 10.5)),
        )
        .child(uf::desc_text(pal, ail_core::i18n::tr("让 Windows 把各进程暂时不用的内存页交还系统（EmptyWorkingSet），不结束任何进程。适合日常随手释放。")));

    let armed = st.confirm_full;
    let full_card = div()
        .w_full()
        .p(px(14.0))
        .radius(tokens::R_M)
        .bg(pal.surface_1)
        .border_1()
        .border_color(if armed { pal.warn } else { pal.outline_var })
        .cursor_pointer()
        .when(!st.busy, |e| e.hover(|s| s.bg(pal.surface_2)))
        .id("rel-full-card")
        .on_click({
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, rcx| {
                    let mut run = false;
                    if let Some(Modal::Release(s)) = r.modal.as_mut() {
                        if s.confirm_full { run = true; } else { s.confirm_full = true; }
                    }
                    if run {
                        r.start_release(true, rcx);
                    }
                    rcx.notify();
                }).ok();
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(icons::icon("bolt", 19.0, pal.warn))
                .child(div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).child(ail_core::i18n::tr("结束非关键进程 + 清理工作集")))
                .child(widgets::pill(pal, if armed { ail_core::i18n::tr("再点一次确认") } else { ail_core::i18n::tr("仅保留关键进程") }, if armed { pal.warn } else { pal.warn }, tokens::alpha(pal.warn, if armed { 0.24 } else { 0.14 }), 10.5)),
        )
        .child(uf::desc_text(pal, ail_core::i18n::tr("结束所有「非关键」用户程序后再收缩工作集。会保留：Windows 系统进程与外壳（资源管理器、任务栏、输入法）、AILancher 自身、正在运行 / 启动中的服务、Windows 目录下的程序，以及 Doubao、Alma、Clash/mihomo 等常驻关键应用。未保存文档的程序请先保存。")));

    body = body.child(safe_card).child(full_card);

    if let Some(res) = &st.result {
        let freed = res.freed;
        let arrow = if freed >= 0 { "↓" } else { "↑" };
        let ab = freed.unsigned_abs();
        let desc = if freed >= 0 { ail_core::tf!("已释放 {} · {} → {}", fmt_bytes(ab), fmt_bytes(res.before), fmt_bytes(res.after)) } else { ail_core::tf!("内存反而增加 {} · {} → {}", fmt_bytes(ab), fmt_bytes(res.before), fmt_bytes(res.after)) };
        let mut card = div()
            .mt(px(14.0))
            .p(px(16.0))
            .radius(tokens::R_M)
            .bg(if freed >= 0 { tokens::alpha(pal.ok, 0.10) } else { tokens::alpha(pal.warn, 0.10) })
            .border_1()
            .border_color(tokens::alpha(if freed >= 0 { pal.ok } else { pal.warn }, 0.4))
            .child(div().text_size(px(26.0)).font_weight(FontWeight::BOLD).text_color(if freed >= 0 { pal.ok } else { pal.warn }).child(format!("{arrow} {}", fmt_bytes(ab))))
            .child(div().mt(px(4.0)).text_size(px(12.0)).text_color(pal.on_surface_var).child(desc));
        if res.killed > 0 {
            let names = if res.killed_names.is_empty() { String::new() } else { format!("：{}", res.killed_names.join("、")) };
            card = card.child(div().mt(px(6.0)).text_size(px(12.0)).child(ail_core::tf!("结束了 {} 个进程{names}", res.killed)));
        }
        card = card.child(div().mt(px(4.0)).text_size(px(12.0)).child(ail_core::tf!("收缩了 {} 个进程的工作集", res.trimmed)));
        if let Some(m) = &res.message {
            if !m.is_empty() {
                card = card.child(div().mt(px(4.0)).text_size(px(11.5)).text_color(pal.on_surface_dim).child(m.clone()));
            }
        }
        body = body.child(card);
    }

    let foot = uf::modal_foot(pal, vec![
        widgets::btn_id(pal, "rel-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, !st.busy, {
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
        }).into_any_element(),
    ]);
    let h: f32 = (if st.result.is_some() { 580.0_f32 } else { 420.0_f32 }).min(vh * 0.88);
    uf::modal_shell(pal, "m-rel", 620.0, h, head, body.into_any_element(), Some(foot), owner.clone())
}

// =========================================================================
// 关于 → 检查更新（查询 GitHub 上 AILancher 自身的最新 Release）
// =========================================================================
fn fmt_update_speed(bps: f64) -> String {
    let v = bps.max(0.0);
    if v >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB/s", v / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", v / (1024.0 * 1024.0))
    } else if v >= 1024.0 {
        format!("{:.0} KB/s", v / 1024.0)
    } else {
        format!("{:.0} B/s", v)
    }
}

fn fmt_update_eta(secs: u64) -> String {
    if secs >= 60 {
        ail_core::tf!("剩余约 {} 分 {} 秒", secs / 60, secs % 60)
    } else {
        ail_core::tf!("剩余约 {} 秒", secs.max(1))
    }
}

fn render_self_update(
    _root: &Root,
    pal: &Palette,
    owner: &WeakEntity<Root>,
    st: &SelfUpdateModalState,
    w: f32,
    h: f32,
) -> AnyElement {
    let head = uf::modal_head(
        pal,
        ail_core::i18n::tr("检查更新"),
        &ail_core::tf!("当前版本 v{VERSION} · 来源 GitHub {}", ail_core::updates::SELF_REPO),
        "su-close",
        owner,
    );
    let mut body = div()
        .id("su-body")
        .px(px(24.0))
        .py(px(14.0))
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap(px(10.0));

    if st.checking {
        body = body.child(uf::desc_text(pal, ail_core::i18n::tr("正在从 GitHub 查询 AILancher 的最新正式版本…")));
    } else if let Some(err) = &st.error {
        body = body.child(uf::alert(pal, "err", ail_core::i18n::tr("检查更新失败"), err));
        body = body.child(uf::desc_text(
            pal,
            ail_core::i18n::tr("请确认网络可以访问 GitHub（可在设置中配置代理或 GitHub Token），然后点「重新检查」。"),
        ));
    } else if let Some(info) = &st.info {
        if info.has_update {
            body = body.child(uf::alert(
                pal,
                "warn",
                &ail_core::tf!("发现新版本 v{}", info.latest),
                &ail_core::tf!(
                    "当前版本 v{}，GitHub 上最新正式版为 v{}，可点击「立即更新」下载并安装。",
                    info.current, info.latest
                ),
            ));
        } else {
            body = body.child(uf::alert(
                pal,
                "ok",
                ail_core::i18n::tr("已是最新版本"),
                &ail_core::tf!("当前 v{}，GitHub 上最新正式版为 v{}。", info.current, info.latest),
            ));
        }
        let date = if info.published_at.len() >= 10 { &info.published_at[..10] } else { &info.published_at };
        let mut meta = ail_core::tf!("最新版本：{}（{}）", info.name, info.tag);
        if !date.is_empty() {
            meta.push_str(&ail_core::tf!(" · 发布时间 {date}"));
        }
        if let Some(an) = &info.asset_name {
            meta.push_str(&format!(
                " · {}（{}）",
                an,
                if info.asset_size > 0 { fmt_bytes(info.asset_size as u64) } else { ail_core::i18n::tr("未知大小").into() }
            ));
        }
        body = body.child(
            div()
                .p(px(12.0))
                .radius(tokens::R_M)
                .bg(pal.surface_1)
                .border_1()
                .border_color(if info.has_update { pal.p } else { pal.outline_var })
                .text_size(px(12.0))
                .text_color(pal.on_surface_var)
                .child(meta),
        );
        if !info.notes.trim().is_empty() {
            body = body.child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.on_surface_dim)
                    .child(ail_core::i18n::tr("更新说明")),
            );
            body = body.child(
                div()
                    .p(px(12.0))
                    .radius(tokens::R_M)
                    .bg(pal.surface_1)
                    .border_1()
                    .border_color(pal.outline_var)
                    .w_full()
                    .min_w(px(0.0))
                    .child(uf::md_lite(pal, &info.notes)),
            );
        }
    } else {
        body = body.child(uf::desc_text(pal, ail_core::i18n::tr("尚未检查。")));
    }
    if st.installing {
        let msg = if st.install_msg.is_empty() { ail_core::i18n::tr("正在下载并安装新版本，请勿关闭应用…") } else { &st.install_msg };
        body = body.child(uf::alert(pal, "info", ail_core::i18n::tr("正在更新"), msg));
        let (stage_label, pct) = match st.phase {
            2 => (ail_core::i18n::tr("正在解压更新包…").to_string(), 100.0_f64),
            3 => (ail_core::i18n::tr("正在安装新版本文件…").to_string(), 100.0_f64),
            4 => (ail_core::i18n::tr("正在准备重启…").to_string(), 100.0_f64),
            _ => {
                let p = if st.total > 0 {
                    (st.downloaded as f64 / st.total as f64 * 100.0).clamp(0.0, 100.0)
                } else {
                    // 服务器未返回 Content-Length 时用往返动画表示仍在下载。
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as f64)
                        .unwrap_or(0.0);
                    let t = ((ms % 1400.0) / 1400.0) as f64;
                    10.0 + if t <= 0.5 { t * 2.0 } else { (1.0 - t) * 2.0 } * 78.0
                };
                (ail_core::i18n::tr("正在下载更新包…").to_string(), p)
            }
        };
        let mut detail = if st.phase <= 1 {
            let mut s = if st.total > 0 {
                ail_core::tf!("已下载 {} / {}", fmt_bytes(st.downloaded), fmt_bytes(st.total))
            } else {
                ail_core::tf!("已下载 {}", fmt_bytes(st.downloaded))
            };
            if st.speed_bps > 0.5 {
                s.push_str(" · ");
                s.push_str(&ail_core::tf!("下载速度 {}", fmt_update_speed(st.speed_bps)));
                if st.total > st.downloaded {
                    let rem = ((st.total - st.downloaded) as f64 / st.speed_bps).ceil().max(1.0) as u64;
                    s.push_str(" · ");
                    s.push_str(&fmt_update_eta(rem));
                }
            }
            s
        } else {
            match st.phase {
                2 => ail_core::tf!("更新包下载完成（{}），正在校验并解压", fmt_bytes(st.downloaded)),
                3 => ail_core::i18n::tr("文件已解压，正在写入程序目录并同步内置模板…").to_string(),
                _ => ail_core::i18n::tr("更新已安装，即将自动重启 AILancher…").to_string(),
            }
        };
        if st.phase <= 1 && detail.is_empty() {
            detail = ail_core::i18n::tr("正在建立连接…").to_string();
        }
        let show_pct = st.phase > 1 || st.total > 0;
        body = body.child(
            div()
                .w_full()
                .p(px(14.0))
                .radius(tokens::R_M)
                .bg(pal.surface_1)
                .border_1()
                .border_color(pal.outline_var)
                .flex()
                .flex_col()
                .gap(px(9.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(stage_label))
                        .child(
                            div()
                                .font_family(tokens::MONO)
                                .text_size(px(12.0))
                                .text_color(pal.p)
                                .child(if show_pct { format!("{:.0}%", pct) } else { String::new() }),
                        ),
                )
                .child(widgets::FlexBar::render(pal.surface_3, pct, pal.p, 8.0, 99.0))
                .child(
                    div()
                        .w_full()
                        .text_size(px(11.5))
                        .line_height(px(17.0))
                        .text_color(pal.on_surface_dim)
                        .child(detail),
                ),
        );
    }
    if st.install_done {
        let msg = if st.install_msg.is_empty() { ail_core::i18n::tr("更新已安装，即将自动重启 AILancher…") } else { &st.install_msg };
        body = body.child(uf::alert(pal, "ok", ail_core::i18n::tr("更新完成"), msg));
    }
    if let Some(err) = &st.install_error {
        body = body.child(uf::alert(pal, "err", ail_core::i18n::tr("自动更新失败"), err));
        body = body.child(uf::desc_text(
            pal,
            ail_core::i18n::tr("程序文件未被改动或已回滚；可点「重新检查」重试，或点「前往下载」手动下载发布包覆盖 ailauncher.exe。"),
        ));
    }

    let busy = st.checking || st.installing || st.install_done;
    let mut btns: Vec<AnyElement> = Vec::new();
    if let Some(info) = st.info.as_ref().filter(|i| i.has_update && !st.checking) {
        let can_install = info.asset_url.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false);
        if can_install {
            let installing = st.installing;
            let enabled = !busy;
            btns.push(
                widgets::btn_id(
                    pal,
                    "su-install",
                    BtnKind::Filled,
                    Some("download"),
                    if installing { ail_core::i18n::tr("更新中…") } else { ail_core::i18n::tr("立即更新") },
                    installing,
                    enabled,
                    {
                        let ow = owner.clone();
                        move |_ev, _w, cx| {
                            ow.update(cx, |r, rcx| r.start_self_update_install(rcx)).ok();
                        }
                    },
                )
                .into_any_element(),
            );
        } else {
            let dl = info.html_url.clone();
            if !dl.is_empty() {
                let enabled = !busy;
                btns.push(
                    widgets::btn_id(pal, "su-download", BtnKind::Filled, Some("download"), ail_core::i18n::tr("前往下载"), false, enabled, {
                        let ow = owner.clone();
                        move |_ev, _w, cx| {
                            ow.update(cx, |r, rcx| r.open_web(&dl, rcx)).ok();
                        }
                    })
                    .into_any_element(),
                );
            }
        }
        let dl = info.asset_url.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| info.html_url.clone());
        if can_install && !dl.is_empty() {
            let enabled = !busy;
            btns.push(
                widgets::btn_id(pal, "su-download", BtnKind::Outlined, Some("download"), ail_core::i18n::tr("手动下载"), false, enabled, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.open_web(&dl, rcx)).ok();
                    }
                })
                .into_any_element(),
            );
        }
        if !info.html_url.is_empty() {
            let url = info.html_url.clone();
            let enabled = !busy;
            btns.push(
                widgets::btn_id(pal, "su-releases", BtnKind::Text, Some("external"), ail_core::i18n::tr("打开发布页"), false, enabled, {
                    let ow = owner.clone();
                    move |_ev, _w, cx| {
                        ow.update(cx, |r, rcx| r.open_web(&url, rcx)).ok();
                    }
                })
                .into_any_element(),
            );
        }
    }
    btns.push(
        widgets::btn_id(
            pal,
            "su-recheck",
            BtnKind::Outlined,
            Some("refresh"),
            if st.checking { ail_core::i18n::tr("检查中…") } else { ail_core::i18n::tr("重新检查") },
            false,
            !busy,
            {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| {
                        // 若后台自动检查已弹出旧信息，手动重新检查直接刷新确认。
                        r.open_self_update_check(rcx);
                    })
                    .ok();
                }
            },
        )
        .into_any_element(),
    );
    btns.push(
        widgets::btn_id(pal, "su-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, !busy, {
            let ow = owner.clone();
            move |_ev, _w, cx| {
                ow.update(cx, |r, cx| r.close_modal(cx)).ok();
            }
        })
        .into_any_element(),
    );
    let foot = uf::modal_foot(pal, btns);
    uf::modal_shell(pal, "m-self-update", w, h, head, body.into_any_element(), Some(foot), owner.clone())
}

// =========================================================================
// 更新日志弹窗
// =========================================================================
fn render_notes(root: &Root, pal: &Palette, owner: &WeakEntity<Root>, w: f32, h: f32) -> AnyElement {
    let notes = root.store.load_release_notes();
    let head = uf::modal_head(pal, ail_core::i18n::tr("更新日志"), ail_core::i18n::tr("AILancher 各版本更新记录（config/release-notes.json）"), "notes-close", owner);
    let mut list = div().id("notes-list").px(px(24.0)).py(px(14.0)).flex_1().min_h(px(0.0)).overflow_y_scrollbar().flex().flex_col().gap(px(10.0));
    let use_en = ail_core::i18n::is_en();
    for v in &notes.versions {
        let cur = v.version.trim_start_matches('v') == VERSION;
        let mut items = div().mt(px(8.0));
        let shown = if use_en && !v.items_en.is_empty() { &v.items_en } else { &v.items };
        for it in shown {
            items = items.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .py(px(2.0))
                    .child(div().w(px(6.0)).h(px(6.0)).mt(px(6.0)).radius(tokens::R_FULL).bg(pal.p).flex_none())
                    .child(div().flex_1().min_w(px(0.0)).text_size(px(12.5)).text_color(pal.on_surface_var).child(it.clone())),
            );
        }
        list = list.child(
            div()
                .p(px(14.0))
                .radius(tokens::R_M)
                .bg(pal.surface_1)
                .border_1()
                .border_color(if cur { pal.p } else { pal.outline_var })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().font_family(tokens::MONO).text_size(px(14.5)).font_weight(FontWeight::BOLD).child(format!("v{}", v.version.trim_start_matches('v'))))
                                .child(if cur { widgets::pill(pal, ail_core::i18n::tr("当前版本"), pal.on_p, pal.p, 10.5).into_any_element() } else { div().into_any_element() }),
                        )
                        .child(div().text_size(px(11.5)).text_color(pal.on_surface_dim).child(v.date.clone().unwrap_or_default())),
                )
                .child(items),
        );
    }
    if notes.versions.is_empty() {
        list = list.child(uf::desc_text(pal, ail_core::i18n::tr("未找到 release-notes.json 或文件为空。")));
    }
    let foot = base_modal_close(pal, vec![
        widgets::btn_id(pal, "notes-close-btn", BtnKind::Outlined, None, ail_core::i18n::tr("关闭"), false, true, {
            let ow = owner.clone();
            move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
        }).into_any_element(),
    ]);
    uf::modal_shell(pal, "m-notes", w, h, head, list.into_any_element(), Some(foot), owner.clone())
}

// =========================================================================
// 退出确认弹窗
// =========================================================================
fn render_quit(root: &Root, pal: &Palette, owner: &WeakEntity<Root>) -> AnyElement {
    let running: Vec<ServiceDef> = root.defs.iter().filter(|d| {
        root.statuses.iter().any(|s| s.id.eq_ignore_ascii_case(&d.id) && matches!(s.state, ail_core::runner::SvcState::Running | ail_core::runner::SvcState::Starting))
    }).cloned().collect();

    let mut body = div().px(px(24.0)).py(px(14.0));
    body = body.child(uf::alert(pal, "err", &ail_core::tf!("还有 {} 个服务正在运行", running.len()), ail_core::i18n::tr("退出 AILancher 会停止下面这些服务。如果只是想让窗口收进托盘、服务继续跑，请点「最小化到托盘」。")));
    let mut list = div().mt(px(12.0)).radius(tokens::R_M).bg(pal.surface_2).p(px(12.0)).max_h(px(220.0)).overflow_y_scrollbar();
    for d in &running {
        list = list.child(
            div().py(px(4.0)).flex().items_center().justify_between()
                .child(div().text_size(px(12.5)).child(d.name.clone()))
                .child(div().font_family(tokens::MONO).text_size(px(11.0)).text_color(pal.on_surface_dim).child(d.id.clone())),
        );
    }
    body = body.child(list);

    let foot = uf::modal_foot(
        pal,
        vec![
            widgets::btn_id(pal, "q-tray-btn", BtnKind::Tonal, Some("minimize"), ail_core::i18n::tr("最小化到托盘"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| {
                    ow.update(cx, |r, rcx| {
                        r.close_modal(rcx);
                        crate::tray::hide_main_window();
                    }).ok();
                }
            }).into_any_element(),
            widgets::btn_id(pal, "q-cancel-btn", BtnKind::Outlined, None, ail_core::i18n::tr("取消"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, cx| r.close_modal(cx)).ok(); }
            }).into_any_element(),
            widgets::btn_id(pal, "q-quit-btn", BtnKind::DangerFilled, Some("exit"), ail_core::i18n::tr("全部停止并退出"), false, true, {
                let ow = owner.clone();
                move |_ev, _w, cx| { ow.update(cx, |r, cx| r.request_exit(cx)).ok(); }
            }).into_any_element(),
        ],
    );
    uf::modal_shell(pal, "m-quit", 540.0, 420.0, uf::modal_head(pal, ail_core::i18n::tr("退出 AILancher"), ail_core::i18n::tr("确认停止服务并退出程序"), "q-close", owner), body.into_any_element(), Some(foot), owner.clone())
}
