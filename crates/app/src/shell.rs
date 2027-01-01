//! 外壳：标题栏 + body（rail + main）+ 浮层。
//!
//! 画面构成与现役 C#/Web UI 一致，元素一个不少：标题栏（品牌标、名称、版本胶囊、
//! 拖动区、主题 / 设置 / 窗口三键）、左侧 rail（资源四项 + 服务分区 + 时钟）、
//! 主区（资源四页 / 服务详情 / 设置屏）、toast、右键菜单。配色、圆角与动效按 GPUI 自己的风格实现。

use arc_gpui::gpui_kit::{Animation, AnimationExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ail_core::config::ConfigStore;
use ail_core::hwinfo::{self, HwInfo};
use ail_core::models::{AppSettings, ServiceDef};
use ail_core::monitor::{Monitor, MonitorSnapshot};
use ail_core::paths::AppPaths;
use ail_core::runner::{ServiceRunner, ServiceStatus, SvcState};
use ail_core::sys;
use arc_gpui::gpui_kit::{
    App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement, Styled, Window, WindowControlArea,
    WeakEntity, div, px,
};

use crate::icons;
use crate::overlays::{self, CtxAction, CtxMenu, ProcAction, ProcMenu};
use crate::pages::{self, Hist, LogLine, View};
use crate::rail;
use crate::tokens::{self, Palette, RadiusExt};
use crate::tray;

/// 标题栏版本胶囊。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 右键菜单尺寸估算（用来把菜单夹在窗口内）。
const MENU_W: f32 = 200.0;
const MENU_H: f32 = 196.0;
const PROC_MENU_W: f32 = 190.0;
const PROC_MENU_H: f32 = 150.0;

/// 控制台最多保留的行数（同现役 `LOG_MAX_LINES`）。
const LOG_MAX_LINES: usize = 2000;

/// rail 底部时钟要显示的本地时间。
#[derive(Clone, Copy)]
pub struct Clock {
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub month: u16,
    pub day: u16,
    pub weekday: u16,
}

impl Clock {
    pub fn now() -> Self {
        let (_y, month, day, hour, minute, second) = sys::local_time();
        Self {
            hour,
            minute,
            second,
            month,
            day,
            weekday: sys::local_weekday(),
        }
    }
    pub fn hms(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

/// toast 级别（图标与底色）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastLevel {
    Info,
    Ok,
    Error,
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub level: ToastLevel,
    pub dying: bool,
}

/// rail 分区头的四个工具按钮。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MiniAction {
    Add,
    CheckUpdates,
    Reload,
    OpenFolder,
}

pub struct Root {
    pub paths: AppPaths,
    pub store: ConfigStore,
    pub runner: Arc<ServiceRunner>,
    pub monitor: Arc<Monitor>,
    pub settings: AppSettings,
    pub defs: Vec<ServiceDef>,
    pub statuses: Vec<ServiceStatus>,
    pub selected: Option<String>,
    /// 有新版本的服务 id（rail 上打更新圆点）。
    pub updates: Vec<String>,
    pub toasts: Vec<Toast>,
    pub next_toast: u64,
    pub ctx: Option<CtxMenu>,
    pub proc_ctx: Option<ProcMenu>,
    pub clock: Clock,
    pub viewport: (f32, f32),

    // ---- 资源监控
    pub snap: Arc<MonitorSnapshot>,
    pub hist: Hist,
    pub last_ts: f64,

    // ---- 硬件信息页
    pub hw: Option<HwInfo>,
    pub hw_loading: bool,
    pub hw_error: String,

    // ---- 进程页
    pub proc_sort: String,
    pub proc_dir: i32,
    /// 进程页搜索框的输入变化订阅（持有期间才会触发重绘）。
    pub proc_search_sub: Option<arc_gpui::gpui_kit::Subscription>,

    // ---- 服务详情页日志
    pub log_lines: Vec<LogLine>,
    pub log_scroll: arc_gpui::gpui_kit::ScrollHandle,
    pub log_next: usize,
    pub log_base: usize,

    // ---- 设置屏（独立页）
    pub settings_open: bool,
    pub settings_tab: String,

    // ---- 表单 / 抽屉 / 弹窗 / 覆盖 / 后台任务
    pub inputs: std::collections::HashMap<String, arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::InputState>>,
    pub areas: std::collections::HashMap<String, arc_gpui::gpui_kit::Entity<arc_gpui::gpui_kit::component::input::TextareaState>>,
    pub drawer: Option<crate::drawer::DrawerState>,
    pub drawer_closing: bool,
    pub drawer_gen: u64,
    pub modal: Option<crate::modals::Modal>,
    pub svc_closing: bool,
    pub svc_epoch: u64,
    pub overrides: ail_core::models::OverridesFile,
    pub logo_svc: Arc<ail_core::logos::LogoService>,
    pub history_store: Arc<ail_core::history::SampleHistoryStore>,
    pub update_mgr: Arc<ail_core::updates::UpdateManager>,
    pub settings_lock: Arc<std::sync::RwLock<AppSettings>>,
    pub minimize_flag: Arc<std::sync::atomic::AtomicBool>,
    pub force_quit: Arc<std::sync::atomic::AtomicBool>,
    pub settings_draft: AppSettings,
    pub settings_backup: Option<AppSettings>,
    pub settings_inputs_loaded: bool,
    /// kind: "ok" | "err" | "busy"。0 = 单行滚动条。
    pub token_test: (String, String),
    /// GitHub 镜像站测试结果 (kind, text)。
    pub mirror_test: (String, String),
    /// 正在从 GitHub 拉取/刷新模板与图标。
    pub syncing_templates: bool,
    /// 模板同步状态 (kind, text)。
    pub template_sync_msg: (String, String),
    /// 模板同步进度（已完成、总数；总数 0 表示仍在读取清单）。
    pub template_sync_done: usize,
    pub template_sync_total: usize,
    /// 模板/实例目录的外部改动监听（F-07 热刷新）。
    pub defs_watch: crate::defs_watch::DefsWatch,
    /// 启动自动检查到新版本但当时有其他弹窗/设置页打开，待界面空闲时弹出。
    pub pending_self_update: Option<ail_core::updates::SelfUpdateInfo>,
    /// 本次运行已经为哪个版本弹过「发现新版本」：同一个版本不再重复弹。
    pub self_update_notified: Option<String>,
    /// GitHub 未配置 Token 限流后，等当前弹窗关闭就自动跳到「设置 → 网络与启动」。
    pub pending_open_network: bool,
    pub basalt_busy: bool,
    pub basalt_msg: Option<(bool, String)>,
    pub ai_models: Vec<ail_core::ai::AiModelInfo>,
    pub ai_models_busy: bool,
    pub ai_models_msg: (String, String),
    pub ai_test_busy: bool,
    pub ai_test_msg: (String, String),
    pub bg_queue: Vec<crate::jobs::BgMsg>,
    pub ns_seq: u64,
    pub last_theme_sig: String,
    pub float_win: Option<arc_gpui::gpui_kit::AnyWindowHandle>,
    pub float_shared: std::sync::Arc<std::sync::Mutex<crate::float_net::SharedRate>>,
    pub hover_win: Option<arc_gpui::gpui_kit::AnyWindowHandle>,
    pub hover_hwnd: isize,
    pub hover_inside_since: Option<std::time::Instant>,
    pub hover_outside_since: Option<std::time::Instant>,
    pub hover_data: std::sync::Arc<std::sync::Mutex<crate::float_net::HoverData>>,
    /// 模板选择弹窗搜索框的输入变化订阅（持有期间才会触发重绘）。
    pub pick_sub: Option<arc_gpui::gpui_kit::Subscription>,
    pub pick_fresh: bool,
    /// 正在后台执行一键部署的服务 id（避免重复点击导致同一目录并发 clone / 写配置）。
    pub deploying: Option<String>,
    /// 应用自更新安装任务是否正在独立下载窗口中进行（避免重复触发）。
    pub self_update_running: bool,
    /// v2.0.0 手机远程控制：管理器（宿主 + 配对）与每秒刷新的状态快照。
    pub remote_mgr: Arc<ail_core::remote::RemoteManager>,
    pub remote_snap: ail_core::remote::RemoteSnapshot,
    /// 远程页「手机 App」卡片二维码（安卓客户端下载页）的 PNG 绝对路径。
    pub app_qr: Option<String>,
}


impl Root {
    pub fn new(
        cx: &mut Context<Self>,
        paths: AppPaths,
        store: ConfigStore,
        runner: Arc<ServiceRunner>,
        monitor: Arc<Monitor>,
        settings: AppSettings,
        defs: Vec<ServiceDef>,
    ) -> Self {
        let overrides = store.load_overrides();
        let defs_sorted = sort_defs(defs);
        let history_store = Arc::new(ail_core::history::SampleHistoryStore::new(&paths));
        history_store.set_limit(settings.sample_history_max.max(0) as usize);
        monitor.set_history(history_store.clone());

        let logo_svc = Arc::new(ail_core::logos::LogoService::new(&paths.logos_dir()));
        let settings_lock = Arc::new(std::sync::RwLock::new(settings.clone()));
        let lock_for_fn = settings_lock.clone();
        let settings_fn: Arc<dyn Fn() -> AppSettings + Send + Sync> = Arc::new(move || {
            lock_for_fn.read().map(|g| g.clone()).unwrap_or_default()
        });
        let update_mgr = Arc::new(ail_core::updates::UpdateManager::new(
            paths.clone(),
            runner.clone(),
            settings_fn,
        ));
        update_mgr.sync_defs(defs_sorted.clone());
        if std::env::var("AIL_NO_NET").map(|v| v != "1").unwrap_or(true) {
            update_mgr.start_auto_timer();
        }
        // 把 settings_lock 挂到全局托盘 flag：关闭窗口行为实时读 settings.minimize_to_tray（tick 同步）
        let minimize_flag = Arc::new(std::sync::atomic::AtomicBool::new(settings.minimize_to_tray));
        let force_quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // v2.0.0：远程控制宿主默认关闭，只有用户在远程页手动开启才监听；
        // 测试钩子 AIL_REMOTE_ON=1 可在构造阶段强制开启。
        let remote_mgr = ail_core::remote::RemoteManager::new(paths.clone());
        // 手机端「Windows 本体更新」控制器：与电脑端关于页共用同一套自更新实现，
        // 但独立于 Root 生命周期，避免手机请求依赖当前打开的页面。
        let app_update = crate::app_update::SelfUpdateController::new(
            runner.clone(),
            settings_lock.clone(),
        );
        // F-26：手机控制台桥必须在任何 Runtime 启动前注入；运行中再注入也会即时生效。
        let mobile_host = Arc::new(crate::mobile_host::MobileHostImpl::new(
            runner.clone(),
            monitor.clone(),
            settings_lock.clone(),
            store.clone(),
            paths.clone(),
            update_mgr.clone(),
            app_update.clone(),
        ));
        remote_mgr.set_host(mobile_host);
        let remote_snap = remote_mgr.snapshot();
        // 升级不留旧版本备份：上一轮自更新可能因为进程占用留下一份，这里补删。
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                ail_core::updates::clean_update_leftovers(dir);
            }
        }
        // 远程页「手机 App」卡片的下载二维码，固定文件名，不随配对二维码轮换。
        let app_qr = ail_core::remote::android_app_qr(&paths);
        // F-07 热刷新：以启动时的模板/实例目录指纹作为基线。
        let defs_watch = crate::defs_watch::DefsWatch::new(&paths);

        let mut this = Self {
            paths,
            store,
            runner,
            monitor: monitor.clone(),
            settings: settings.clone(),
            settings_draft: settings.clone(),
            defs: defs_sorted,
            statuses: Vec::new(),
            selected: Some(std::env::var("AIL_TEST_PAGE").unwrap_or_else(|_| "__overview".into())),
            updates: Vec::new(),
            toasts: Vec::new(),
            next_toast: 1,
            ctx: None,
            proc_ctx: None,
            clock: Clock::now(),
            viewport: (1280.0, 820.0),
            hist: Hist::default(),
            snap: monitor.snapshot(),
            last_ts: 0.0,
            hw: None,
            hw_loading: false,
            hw_error: String::new(),
            proc_sort: "cpu".into(),
            proc_dir: -1,
            proc_search_sub: None,
            log_lines: Vec::new(),
            log_scroll: arc_gpui::gpui_kit::ScrollHandle::new(),
            log_next: 0,
            log_base: 0,
            settings_open: false,
            settings_tab: "appearance".into(),
            inputs: std::collections::HashMap::new(),
            areas: std::collections::HashMap::new(),
            drawer: None,
            drawer_closing: false,
            drawer_gen: 0,
            modal: None,
            svc_closing: false,
            svc_epoch: 0,
            overrides,
            logo_svc,
            history_store,
            update_mgr,
            settings_lock,
            minimize_flag,
            force_quit,
            settings_backup: None,
            settings_inputs_loaded: false,
            token_test: (String::new(), String::new()),
            mirror_test: (String::new(), String::new()),
            syncing_templates: false,
            template_sync_msg: (String::new(), String::new()),
            template_sync_done: 0,
            template_sync_total: 0,
            defs_watch,
            pending_self_update: None,
            self_update_notified: None,
            pending_open_network: false,
            basalt_busy: false,
            basalt_msg: None,
            ai_models: Vec::new(),
            ai_models_busy: false,
            ai_models_msg: (String::new(), String::new()),
            ai_test_busy: false,
            ai_test_msg: (String::new(), String::new()),
            bg_queue: Vec::new(),
            ns_seq: 1,
            last_theme_sig: String::new(),
            float_win: None,
            float_shared: std::sync::Arc::new(std::sync::Mutex::new(crate::float_net::SharedRate::default())),
            hover_win: None,
            hover_hwnd: 0,
            hover_inside_since: None,
            hover_outside_since: None,
            hover_data: std::sync::Arc::new(std::sync::Mutex::new(crate::float_net::HoverData::default())),
            pick_sub: None,
            pick_fresh: true,
            self_update_running: false,
            deploying: None,
            remote_mgr,
            remote_snap,
            app_qr,
        };
        this.statuses = this.runner.statuses();
        this.start_ticker(cx);
        let no_net = std::env::var("AIL_NO_NET").map(|v| v == "1").unwrap_or(false);
        let hidden = std::env::var("AIL_START_HIDDEN").map(|v| v == "1").unwrap_or(false)
            || std::env::args().any(|a| a == "--tray" || a == "--hidden");
        let offscreen = std::env::var("AIL_OFFSCREEN").map(|v| v == "1").unwrap_or(false);
        let auto_check = this.settings.auto_check_self_update;
        if auto_check && !no_net && !hidden && !offscreen {
            this.start_startup_self_update_check(cx);
        }
        if !no_net {
            this.start_template_sync_if_needed(cx);
        }
        this
    }

    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| this.tick(cx)).is_ok();
                
                if !alive {
                    break;
                }
            }
        })
        .detach();
        // 悬浮窗悬停探测要快于 1s 主节拍（90ms），只做少量 Win32 取坐标/矩形判断，不触发整页重绘。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(90)).await;
                if this
                    .update(cx, |this, cx| crate::float_net::poll_float_hover(this, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {

        self.clock = Clock::now();
        self.statuses = self.runner.statuses();

        // GitHub 请求因未配置 Token 触发匿名限流：全局引导到设置网络页填写 Token。
        if ail_core::http::take_github_token_guidance() {
            let has_token = self
                .settings
                .github_token
                .as_deref()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false);
            if !has_token {
                self.toast(
                    ail_core::i18n::tr("GitHub 请求失败：当前未配置 GitHub Token（匿名仅 60 次/小时），请在「设置 → 网络与启动」填写 Token"),
                    ToastLevel::Error,
                    cx,
                );
                if self.modal.is_none() {
                    if !(self.settings_open && self.settings_tab == "network") {
                        self.open_settings_tab("network", cx);
                    }
                } else {
                    self.pending_open_network = true;
                }
            }
        }
        if self.pending_open_network && self.modal.is_none() {
            self.pending_open_network = false;
            let has_token = self
                .settings
                .github_token
                .as_deref()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false);
            if !has_token && !(self.settings_open && self.settings_tab == "network") {
                self.open_settings_tab("network", cx);
            }
        }
        // 启动自动检查发现的新版本：若之前有其他弹窗/设置页打开，等空闲后补弹。
        if self.modal.is_none() && !self.settings_open {
            if let Some(info) = self.pending_self_update.take() {
                if self.settings.auto_check_self_update && info.has_update {
                    self.self_update_notified = Some(info.latest.clone());
                    self.modal = Some(crate::modals::Modal::SelfUpdate(crate::modals::SelfUpdateModalState {
                        checking: false,
                        info: Some(info),
                        ..Default::default()
                    }));
                    cx.notify();
                }
            }
        }

        let id = self.selected.clone().unwrap_or_default();
        let on_res = rail::is_res_id(&id);
        self.monitor
            .set_view(on_res && id != "__hardware" && id != "__remote", id == "__procs");
        let has_running = self
            .statuses
            .iter()
            .any(|s| matches!(s.state, SvcState::Starting | SvcState::Running));
        self.monitor.set_recording(
            self.settings.sample_history_enabled,
            has_running,
            self.settings.sample_history_threshold,
        );

        // 监控快照 + 本地滚动历史（每出现一个新快照才入队）
        let snap = self.monitor.snapshot();
        if snap.ts > 0.0 && snap.ts != self.last_ts {
            self.last_ts = snap.ts;
            self.hist.push(&snap);
            // 磁盘消失时清掉对应历史
            let names: Vec<String> = snap.disks.iter().map(|d| d.name.clone()).collect();
            self.hist.disk.retain(|k, _| names.contains(k));
        }
        // 火绒悬停详情窗的实时数据（共享给独立窗口，不阻塞 Root 借用）
        if let Ok(mut g) = self.hover_data.lock() {
            *g = crate::float_net::build_hover_data(self.palette().dark, snap.net_up, snap.net_down, &snap.procs);
        }
        self.snap = snap;
        // v2.0.0：远程控制状态快照（连接数/帧率/中继状态等）
        self.remote_snap = self.remote_mgr.snapshot();

        // 自动化测试钩子：AIL_REMOTE_TEST_ROTATE=1 时第 6 拍自动换配对码（验证旧链接失效 / 旧码被拒流程）
        static REMOTE_UI_STEP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if std::env::var("AIL_REMOTE_TEST_ROTATE").map(|v| v == "1").unwrap_or(false) {
            let step = REMOTE_UI_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if step == 6 {
                self.remote_mgr.rotate_code();
                self.remote_snap = self.remote_mgr.snapshot();
                ail_core::applog::info("[remote] [test] 自动换码钩子已触发");
            }
        }

        // 流量悬浮窗：共享速率与近 30 点下载历史，并同步开关状态
        self.monitor.set_overlay(self.settings.traffic_overlay);
        if let Ok(mut g) = self.float_shared.lock() {
            g.up = self.snap.net_up;
            g.down = self.snap.net_down;
            g.down_hist = self.hist.down.iter().rev().take(30).rev().copied().collect::<Vec<f64>>().try_into().unwrap_or([0.0; 30]);
        }
        crate::float_net::sync_float(self, cx);

        // 自动化测试钩子：模拟点击设置开关（第 3 拍）与保存按钮（第 4 拍）
        pub(crate) static FLOAT_UI_STEP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if std::env::var("AIL_TEST_FLOAT_TOGGLE_SAVE").map(|v| v == "1").unwrap_or(false) {
            let step = FLOAT_UI_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if step == 2 {
                self.open_settings_tab("window", cx);
                self.toggle_traffic_float_draft(cx);
            } else if step == 5 {
                crate::settings_page::commit_settings(self, cx);
            }
        }
        if std::env::var("AIL_TEST_FLOAT_THEME_SAVE").map(|v| v == "1").unwrap_or(false) {
            let step = FLOAT_UI_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if step == 2 {
                self.open_settings_tab("window", cx);
                let th = std::env::var("AIL_TEST_FLOAT_THEME_VALUE").unwrap_or_else(|_| "huorong".into());
                crate::settings_page::set_traffic_theme_draft(self, &th, cx);
            } else if step == 7 {
                crate::settings_page::commit_settings(self, cx);
            }
        }
        if std::env::var("AIL_TEST_FLOAT_CUSTOM_SAVE").map(|v| v == "1").unwrap_or(false) {
            let step = FLOAT_UI_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if step == 2 {
                self.open_settings_tab("window", cx);
                crate::settings_page::apply_test_custom_draft(self, cx);
            } else if step == 7 {
                crate::settings_page::commit_settings(self, cx);
            }
        }
        if std::env::var("AIL_TEST_THEME_FLIP").map(|v| v == "1").unwrap_or(false) {
            let step = FLOAT_UI_STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if step == 12 {
                self.settings.theme = if self.settings.theme == "light" { "dark".into() } else { "light".into() };
                cx.notify();
            }
        }
        if tray::take_float_toggle_request() {
            self.settings.traffic_overlay = !self.settings.traffic_overlay;
            self.settings_draft.traffic_overlay = self.settings.traffic_overlay;
            self.store.save_settings(&self.settings);
            crate::float_net::sync_float(self, cx);
        }

        // 硬件页：切到该页即自动采集
        if id == "__hardware" && self.hw.is_none() && !self.hw_loading {
            self.refresh_hardware(cx);
        }

        // 服务详情页：控制台日志轮询（约 800ms～1s 一次）
        if !on_res && !id.is_empty() && !self.settings_open {
            self.poll_logs();
        }

        if let Ok(mut g) = self.settings_lock.write() {
            *g = self.settings.clone();
        }
        self.minimize_flag.store(self.settings.minimize_to_tray, std::sync::atomic::Ordering::SeqCst);

        if tray::quit_requested() {
            crate::float_net::close_float_now(self, cx);
            self.runner.stop_all();
            tray::shutdown();
            self.force_quit.store(true, std::sync::atomic::Ordering::SeqCst);
            cx.quit();
            return;
        }

        // 更新器状态：rail 橙点、安装完成回填、日志
        self.updates = self.update_mgr.updates().into_iter().filter(|(_, u)| u.available).map(|(id, _)| id).collect();
        let mut need_reload = false;
        let def_ids: Vec<(String, String)> = self.defs.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
        for (did, dname) in def_ids {
            let u = self.update_mgr.get(&did);
            if !u.installing {
                if let Some((ok, _msg)) = self.update_mgr.take_install_result(&did) {
                    if ok {
                        need_reload = true;
                    }
                    // 安装进度、结果和命令详情统一显示在独立下载窗口中。
                }
            }
        }
        if need_reload { self.reload_services(cx); }

        // F-07 热刷新：外部改了模板/实例文件（编辑器、脚本、手工替换）→ 两拍稳定后自动重载。
        // 弹窗打开、正在同步模板、正在部署时先不打断，等空闲后再生效。
        let watch_gate = self.modal.is_none() && !self.syncing_templates && self.deploying.is_none();
        if self.defs_watch.poll(&self.paths, watch_gate) {
            self.reload_services_soft(cx);
            self.toast(
                ail_core::i18n::tr("模板或实例文件已变化，已自动重载"),
                ToastLevel::Info,
                cx,
            );
        }
        if crate::take_close_pending() {
            self.request_window_close(cx);
        }
        // 采样历史打开时自动刷新今日记录（4s）
        if let Some(crate::modals::Modal::History(st)) = self.modal.as_mut() {
            if st.detail_ts.is_none() && st.date == ail_core::history::today() && st.last_refresh.elapsed() >= std::time::Duration::from_secs(4) {
                st.reload_for(&self.history_store, None);
            }
        }
        // 服务运行状态更新（每 1s）
        self.statuses = self.runner.statuses();
        cx.notify();
    }

    /// 选中 rail 项（资源页或服务）。
    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() == Some(id) {
            self.ctx = None;
            self.settings_open = false;
            return;
        }
        self.selected = Some(id.to_string());
        self.ctx = None;
        self.proc_ctx = None;
        self.settings_open = false;
        if !rail::is_res_id(id) {
            self.log_lines.clear();
            self.log_next = 0;
            self.log_base = 0;
        }
    }

    pub fn close_ctx(&mut self) {
        self.ctx = None;
        self.proc_ctx = None;
    }

    /// 右键服务项：弹菜单，位置夹在窗口内。
    pub fn open_ctx(&mut self, id: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(def) = self.defs.iter().find(|d| d.id == id) else {
            return;
        };
        let title = if def.name.is_empty() {
            def.id.clone()
        } else {
            def.name.clone()
        };
        let x = f32::from(pos.x).min(self.viewport.0 - MENU_W - 8.0).max(8.0);
        let y = f32::from(pos.y).min(self.viewport.1 - MENU_H - 8.0).max(8.0);
        self.proc_ctx = None;
        self.ctx = Some(CtxMenu {
            id: def.id.clone(),
            title,
            x,
            y,
        });
        cx.notify();
    }

    /// 右键进程行：弹进程菜单。
    pub fn open_proc_ctx(&mut self, pid: u32, name: &str, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let x = f32::from(pos.x).min(self.viewport.0 - PROC_MENU_W - 8.0).max(8.0);
        let y = f32::from(pos.y).min(self.viewport.1 - PROC_MENU_H - 8.0).max(8.0);
        self.ctx = None;
        self.proc_ctx = Some(ProcMenu {
            pid,
            name: name.to_string(),
            x,
            y,
        });
        cx.notify();
    }

    /// 服务右键菜单项。
    pub fn ctx_action(&mut self, action: CtxAction, cx: &mut Context<Self>) {
        let Some(menu) = self.ctx.take() else {
            return;
        };
        match action {
            CtxAction::Edit => self.open_edit_service_modal(&menu.id, cx),
            CtxAction::Delete => {
                self.modal = Some(crate::modals::Modal::DeleteSvc(crate::modals::DeleteSvcState { id: menu.id, busy: false }));
            }
            CtxAction::Params => self.open_drawer(&menu.id, cx),
            CtxAction::Folder => self.reveal_service_dir(&menu.id, cx),
        }
        cx.notify();
    }

    /// 进程右键菜单项。
    pub fn proc_action(&mut self, action: ProcAction, cx: &mut Context<Self>) {
        let Some(menu) = self.proc_ctx.take() else {
            return;
        };
        let snap = self.snap.clone();
        match action {
            ProcAction::CopyPid => {
                cx.write_to_clipboard(arc_gpui::gpui_kit::ClipboardItem::new_string(menu.pid.to_string()));
                self.toast(ail_core::tf!("已复制 PID {}", menu.pid), ToastLevel::Ok, cx);
            }
            ProcAction::Locate => {
                let exe = snap
                    .procs
                    .iter()
                    .find(|p| p.pid == menu.pid)
                    .map(|p| p.exe.clone())
                    .unwrap_or_default();
                if exe.is_empty() {
                    self.toast(ail_core::i18n::tr("无法定位该进程的可执行文件"), ToastLevel::Error, cx);
                } else {
                    self.reveal(&exe, cx);
                }
            }
            ProcAction::Kill => {
                ail_core::proc::kill_pid(menu.pid);
                self.toast(ail_core::tf!("已结束 {} (#{})", menu.name, menu.pid), ToastLevel::Ok, cx);
            }
        }
        cx.notify();
    }

    /// rail 分区头工具按钮。
    pub fn mini(&mut self, action: MiniAction, cx: &mut Context<Self>) {
        match action {
            MiniAction::Add => self.open_new_service_modal(cx),
            MiniAction::CheckUpdates => self.open_update_check(cx),
            MiniAction::Reload => {
                let defs = sort_defs(self.store.load_services());
                self.runner.set_overrides(self.store.load_overrides());
                self.runner.sync_defs(defs.clone());
                let n = defs.len();
                self.defs = defs;
                if let Some(sel) = self.selected.clone() {
                    if !self.defs.iter().any(|d| d.id == sel) {
                        self.selected = None;
                    }
                }
                self.toast(ail_core::tf!("配置已重新加载 · {n} 个服务"), ToastLevel::Ok, cx);
            }
            MiniAction::OpenFolder => {
                let dir = self.paths.services_dir().to_string_lossy().to_string();
                self.reveal(&dir, cx);
            }
        }
        cx.notify();
    }

    /// 主题按钮：dark → light → system → dark，立即保存并弹 toast。
    pub fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        let next = match self.settings.theme.as_str() {
            "dark" => "light",
            "light" => "system",
            _ => "dark",
        };
        self.settings.theme = next.to_string();
        let _ = self.store.save_settings(&self.settings);
        let label = match next {
            "dark" => ail_core::i18n::tr("深色"),
            "light" => ail_core::i18n::tr("浅色"),
            _ => ail_core::i18n::tr("跟随系统"),
        };
        self.toast(label, ToastLevel::Info, cx);
        cx.notify();
    }

    /// 设置屏（独立页）：默认「外观」分组，打开时备份当前设置用于取消回滚。
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings_open {
            self.settings_backup = Some(self.settings.clone());
            self.settings_draft = self.settings.clone();
            self.settings_inputs_loaded = false;
            self.settings_tab = "appearance".into();
        }
        self.settings_open = true;
        self.ctx = None;
        self.proc_ctx = None;
        self.drawer = None;
        cx.notify();
    }

    pub fn toggle_traffic_float_draft(&mut self, cx: &mut Context<Self>) {
        self.settings_draft.traffic_overlay = !self.settings_draft.traffic_overlay;
        cx.notify();
    }

    pub fn open_settings_tab(&mut self, tab: &str, cx: &mut Context<Self>) {
        self.open_settings(cx);
        self.settings_tab = tab.to_string();
        cx.notify();
    }

    /// 弹一条 toast：2.2s 后开始 180ms 淡出，再移除（error 是 4.2s）。
    pub fn toast(&mut self, text: impl Into<String>, level: ToastLevel, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            text: text.into(),
            level,
            dying: false,
        });
        let ms = if matches!(level, ToastLevel::Error) {
            4200
        } else {
            2200
        };
        // 截图 / 自动化钩子：AIL_TOAST_HOLD 非空时 toast 常驻不消失。
        if std::env::var("AIL_TOAST_HOLD")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
        {
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(ms)).await;
            if this
                .update(cx, |root, cx| {
                    if let Some(t) = root.toasts.iter_mut().find(|t| t.id == id) {
                        t.dying = true;
                    }
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            this.update(cx, |root, cx| {
                root.toasts.retain(|t| t.id != id);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ------------------------------------------------------------ 服务操作

    pub fn start_service(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        if let Some(def) = self.defs.iter().find(|d| d.id.eq_ignore_ascii_case(id)).cloned() {
            let ov = crate::drawer::find_ov(&self.overrides, &def.id);
            let cmd = ail_core::command::build(&def, ov);
            let exe = cmd.exe.trim().trim_matches('"').trim().to_string();
            let is_path = exe.contains('\\') || exe.contains('/');
            let missing = exe.is_empty() || (is_path && !Path::new(&exe).is_file());
            if missing {
                let deployable = def.deploy.is_some()
                    || def.update.as_ref().map(|u| {
                        let kind = u.kind.trim();
                        !kind.is_empty()
                            && kind != "none"
                            && (u.repo.as_deref().unwrap_or("").trim().len() > 0
                                || u.package.as_deref().unwrap_or("").trim().len() > 0
                                || u.install_type.as_deref().unwrap_or("").trim().len() > 0)
                    }).unwrap_or(false);
                ail_core::applog::warn(format!("start {id} blocked: missing executable ({exe:?})"));
                self.modal = Some(crate::modals::Modal::MissingExe(crate::modals::MissingExeState {
                    id: def.id.clone(),
                    name: if name.trim().is_empty() { def.id.clone() } else { name.to_string() },
                    deployable,
                }));
                cx.notify();
                return;
            }
        }
        let runner = self.runner.clone();
        let id_s = id.to_string();
        crate::jobs::spawn_bg(cx, move || {
            let res = runner.start(&id_s);
            crate::jobs::BgMsg::SvcActionDone {
                id: id_s,
                action: "start".into(),
                msg: res.as_ref().err().cloned().unwrap_or_default(),
                ok: res.is_ok(),
            }
        });
        self.toast(ail_core::tf!("正在启动 {name}"), ToastLevel::Info, cx);
        self.log_lines.clear();
        self.log_next = 0;
        self.log_base = 0;
        cx.notify();
    }

    pub fn stop_service(&mut self, id: &str, cx: &mut Context<Self>) {
        let runner = self.runner.clone();
        let id_s = id.to_string();
        crate::jobs::spawn_bg(cx, move || {
            let res = runner.stop(&id_s);
            crate::jobs::BgMsg::SvcActionDone {
                id: id_s,
                action: "stop".into(),
                msg: res.as_ref().err().cloned().unwrap_or_default(),
                ok: res.is_ok(),
            }
        });
        cx.notify();
    }

    pub fn restart(&mut self, id: &str, cx: &mut Context<Self>) {
        let runner = self.runner.clone();
        let id_s = id.to_string();
        crate::jobs::spawn_bg(cx, move || {
            let res = runner.restart(&id_s);
            crate::jobs::BgMsg::SvcActionDone {
                id: id_s,
                action: "restart".into(),
                msg: res.as_ref().err().cloned().unwrap_or_default(),
                ok: res.is_ok(),
            }
        });
        cx.notify();
    }

    pub fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.runner.stop_all();
        self.toast(ail_core::i18n::tr("已发出停止全部服务指令"), ToastLevel::Info, cx);
        cx.notify();
    }

    pub fn open_web(&mut self, url: &str, cx: &mut Context<Self>) {
        use std::os::windows::process::CommandExt;
        let no_win = 0x0800_0000u32; // CREATE_NO_WINDOW
        let mut opened = false;
        if let Some(edge) = self.settings.edge_path.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let ep = Path::new(edge);
            if ep.is_file() {
                // 直接拉起 Edge，去掉 cmd /c start 中转（消除黑 cmd 一闪而过）并带 CREATE_NO_WINDOW
                if Command::new(edge).arg(format!("--app={url}")).creation_flags(no_win).spawn().is_ok() {
                    opened = true;
                }
            }
        }
        if !opened {
            for cand in [
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            ] {
                if Path::new(cand).is_file()
                    && Command::new(cand).arg(format!("--app={url}")).creation_flags(no_win).spawn().is_ok()
                {
                    opened = true;
                    break;
                }
            }
        }
        if !opened {
            let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(no_win).spawn();
        }
        cx.notify();
    }

    pub fn open_log_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        self.reveal_service(id, cx);
    }

    pub fn reveal_service(&mut self, id: &str, cx: &mut Context<Self>) {
        let target = self
            .statuses
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(id))
            .and_then(|s| s.log_path.clone());
        match target {
            Some(path) => self.reveal(&path, cx),
            None => {
                let dir = self.paths.log_dir();
                if dir.is_dir() {
                    self.reveal(&dir.to_string_lossy(), cx);
                } else {
                    self.toast(ail_core::i18n::tr("还没有可打开的位置"), ToastLevel::Info, cx);
                }
            }
        }
    }

    /// 右键「打开程序目录」：定位主程序 exe 或打开 cwd / 程序所在目录（不定位日志文件）。
    pub fn reveal_service_dir(&mut self, id: &str, cx: &mut Context<Self>) {
        let def = self.defs.iter().find(|d| d.id.eq_ignore_ascii_case(id)).cloned();
        let Some(def) = def else {
            self.reveal(&self.paths.services_dir().to_string_lossy(), cx);
            return;
        };
        if let Some(p0) = def.processes.first() {
            let exe = ail_core::command::expand_env_vars(&p0.exe);
            let cand = PathBuf::from(&exe);
            if cand.is_absolute() && cand.exists() {
                self.reveal(&cand.to_string_lossy(), cx);
                return;
            }
            if let Some(cwd) = def.cwd.clone().or_else(|| p0.cwd.clone()) {
                let dir = PathBuf::from(ail_core::command::expand_env_vars(&cwd));
                if dir.is_dir() {
                    self.reveal(&dir.to_string_lossy(), cx);
                    return;
                }
            }
        }
        if let Some(cwd) = def.cwd {
            let dir = PathBuf::from(ail_core::command::expand_env_vars(&cwd));
            if dir.is_dir() {
                self.reveal(&dir.to_string_lossy(), cx);
                return;
            }
        }
        self.toast(ail_core::tf!("{} 的程序目录不存在", def.name), ToastLevel::Info, cx);
    }

    /// 用资源管理器打开目录，或定位到文件。
    /// 注意：路径先统一为正斜杠/反斜杠并展开环境变量；`explorer /select,` 与路径分成两个参数传，
    /// 不要把 `/select,"..."` 拼成一个带引号的参数（Command 会转义内嵌引号，导致资源管理器打开到错误位置）。
    pub fn reveal(&mut self, target: &str, cx: &mut Context<Self>) {
        let normalized = ail_core::command::normalize_win_path(target);
        let p = Path::new(&normalized);
        if p.is_file() {
            let path = normalized.clone();
            // 资源管理器定位放到后台线程，避免 Shell/COM 在 UI 线程同步调用导致崩溃。
            let _ = std::thread::Builder::new().name("ail-reveal".into()).spawn(move || {
                let _ = Command::new("explorer.exe").arg("/select,").arg(&path).spawn();
            });
        } else if p.is_dir() {
            let path = normalized.clone();
            let _ = std::thread::Builder::new().name("ail-reveal".into()).spawn(move || {
                let _ = Command::new("explorer.exe").arg(&path).spawn();
            });
        } else {
            self.toast(ail_core::tf!("路径不存在：{normalized}"), ToastLevel::Info, cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------ 日志


    fn poll_logs(&mut self) {
        let Some(id) = self.selected.clone() else { return };
        if rail::is_res_id(&id) {
            return;
        }
        let (next, lines) = self.runner.logs(&id, self.log_next);
        if lines.is_empty() {
            if next < self.log_next {
                self.log_lines.clear();
                self.log_base = 0;
            }
            self.log_next = next;
            return;
        }
        if next < self.log_next {
            self.log_lines.clear();
            self.log_base = 0;
        } else if next == self.log_next {
            return;
        }
        self.log_next = next;
        let tm = self.clock.hms();
        for line in lines {
            self.log_lines.push(LogLine {
                no: self.log_base + self.log_lines.len() + 1,
                time: tm.clone(),
                text: line,
            });
        }
        if self.log_lines.len() > LOG_MAX_LINES {
            let over = self.log_lines.len() - LOG_MAX_LINES;
            self.log_lines.drain(0..over);
            self.log_base += over;
        }
        // 新日志到达后始终滚动到底部，保证控制台默认展示最新一条。
        self.log_scroll.scroll_to_bottom();
    }

    // ------------------------------------------------------------ 资源页

    pub fn sort_procs(&mut self, key: &str) {
        if self.proc_sort == key {
            self.proc_dir = -self.proc_dir;
        } else {
            self.proc_sort = key.to_string();
            self.proc_dir = if key == "name" { 1 } else { -1 };
        }
    }

    pub fn refresh_hardware(&mut self, cx: &mut Context<Self>) {
        if self.hw_loading {
            return;
        }
        self.hw_loading = true;
        self.hw_error.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { hwinfo::collect(false) })
                .await;
            this.update(cx, |root, cx| {
                root.hw = Some(res);
                root.hw_loading = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn copy_hw_summary(&mut self, cx: &mut Context<Self>) {
        if let Some(hw) = self.hw.as_ref() {
            let txt = crate::page_hw::summary_text(hw);
            cx.write_to_clipboard(arc_gpui::gpui_kit::ClipboardItem::new_string(txt));
            self.toast(ail_core::i18n::tr("概要已复制到剪贴板"), ToastLevel::Ok, cx);
        }
        cx.notify();
    }

    pub fn open_drawer(&mut self, id: &str, cx: &mut Context<Self>) {
        crate::drawer::open(self, id, cx);
        cx.notify();
    }

    pub fn close_drawer(&mut self, cx: &mut Context<Self>) {
        if self.drawer.is_none() || self.drawer_closing {
            return;
        }
        if !tokens::anim_enabled() {
            self.drawer = None;
            cx.notify();
            return;
        }
        // 先播放 220ms 收起动画，再把状态置空；期间若又重新打开，用代号防止旧任务误清空。
        self.drawer_gen = self.drawer_gen.wrapping_add(1);
        let dg = self.drawer_gen;
        self.drawer_closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(230)).await;
            this.update(cx, |r, cx| {
                if r.drawer_gen == dg && r.drawer_closing {
                    r.drawer = None;
                    r.drawer_closing = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(crate::modals::Modal::Svc(_))) {
            if self.svc_closing {
                return;
            }
            if tokens::anim_enabled() {
                self.svc_closing = true;
                let epoch = self.svc_epoch;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(170)).await;
                    this.update(cx, |r, cx| {
                        if r.svc_epoch == epoch && r.svc_closing {
                            r.modal = None;
                            r.svc_closing = false;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
                return;
            }
        }
        self.modal = None;
        self.svc_closing = false;
        cx.notify();
    }

    pub fn open_version_modal(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.defs.iter().find(|d| d.id == id).map(|d| d.schema.is_some() && d.schema_missing).unwrap_or(false) {
            self.toast(ail_core::i18n::tr("服务模板尚未加载完成，正在同步中，请稍候再试"), ToastLevel::Info, cx);
            return;
        }
        let u = self.update_mgr.get(id);
        // GitHub 提交型更新源（如 PanSou）旧缓存只存了 1 条最新提交，需要重拉完整提交列表；
        // 打开弹窗时若发现列表为空或只有 1 条，自动检查更新补齐最近 30 个提交。
        let needs_commit_list = u.kind.as_deref() == Some("github-commits") && u.releases.len() < 2;
        if (!u.checked || u.releases.is_empty() || needs_commit_list)
            && !u.checking
            && std::env::var("AIL_NO_NET").map(|v| v != "1").unwrap_or(true)
        {
            // 旧 github-commits 缓存只有 1 条时强制刷新，避免被 5 分钟节流拦截后仍显示单条列表。
            self.update_mgr.start_check(needs_commit_list, true);
        }
        self.modal = Some(crate::modals::Modal::Version(crate::modals::VersionModalState { svc_id: id.to_string(), sel_tag: None }));
        cx.notify();
    }

    pub fn open_update_check(&mut self, cx: &mut Context<Self>) {
        self.modal = Some(crate::modals::Modal::Check);
        if std::env::var("AIL_NO_NET").map(|v| v != "1").unwrap_or(true) {
            self.update_mgr.start_check(true, true);
        }
        cx.notify();
    }

    pub fn request_window_close(&mut self, cx: &mut Context<Self>) {
        if self.settings.minimize_to_tray {
            tray::hide_main_window();
            return;
        }
        let has_running = self.statuses.iter().any(|s| matches!(s.state, SvcState::Running | SvcState::Starting));
        if self.settings.confirm_quit && has_running {
            self.modal = Some(crate::modals::Modal::Quit);
            cx.notify();
        } else {
            self.request_exit(cx);
        }
    }

    pub fn request_exit(&mut self, cx: &mut Context<Self>) {
        crate::float_net::close_float_now(self, cx);
        self.force_quit.store(true, std::sync::atomic::Ordering::SeqCst);
        self.runner.stop_all();
        tray::shutdown();
        cx.quit();
    }

    pub fn palette(&self) -> Palette {
        let dark = match self.settings.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => !sys::apps_use_light_theme(),
        };
        tokens::palette(dark, &self.settings.seed)
    }
}

/// 服务排序与现役一致：`OrderBy(order).ThenBy(name, OrdinalIgnoreCase)`。
fn sort_defs(mut defs: Vec<ServiceDef>) -> Vec<ServiceDef> {
    defs.sort_by(|a, b| {
        a.order
            .partial_cmp(&b.order)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    defs
}

/// 标题栏（46px）。
fn titlebar(pal: &Palette, dark: bool, entity: &WeakEntity<Root>) -> impl IntoElement {
    let pal = *pal;
    let e_theme = entity.clone();
    let e_settings = entity.clone();

    div()
        .h(px(tokens::TITLE_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.0))
        .pl(px(14.0))
        .pr(px(6.0))
        .bg(pal.bg)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.0))
                .child(
                    div()
                        .w(px(20.0))
                        .h(px(20.0))
                        .p(px(3.0))
                        .radius(6.0)
                        .bg(pal.p)
                        .text_color(pal.on_p)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icons::brand_mark(14.0, pal.on_p)),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.on_surface_var)
                        .child("AILancher"),
                )
                .child(
                    div()
                        .font_family(tokens::MONO)
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(14.0))
                        .px(px(6.0))
                        .py(px(1.0))
                        .radius(tokens::R_FULL)
                        .text_color(pal.on_surface_dim)
                        .bg(pal.surface_2)
                        .border_1()
                        .border_color(pal.outline_var)
                        .whitespace_nowrap()
                        .id("ver-capsule")
                        .cursor_pointer()
                        .on_click({
                            let e_ver = entity.clone();
                            move |_ev, _w, cx| {
                                e_ver.update(cx, |r, cx| {
                                    r.modal = Some(crate::modals::Modal::Notes);
                                    cx.notify();
                                }).ok();
                            }
                        })
                        .child(format!("v{VERSION}")),
                ),
        )
        .child(
            div()
                .id("title-drag")
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(icon_btn(
                    &pal,
                    "title-theme",
                    if dark { "moon" } else { "sun" },
                    move |_ev, _w, cx| {
                        e_theme.update(cx, |root, cx| root.cycle_theme(cx)).ok();
                    },
                ))
                .child(icon_btn(
                    &pal,
                    "title-settings",
                    "gear",
                    move |_ev, _w, cx| {
                        e_settings.update(cx, |root, cx| root.open_settings(cx)).ok();
                    },
                ))
                .child(div().w(px(1.0)).h(px(18.0)).bg(pal.outline_var).mx(px(6.0)))
                .child(win_btn(
                    &pal,
                    "title-min",
                    "min",
                    WindowControlArea::Min,
                    false,
                ))
                .child(win_btn(
                    &pal,
                    "title-max",
                    "max",
                    WindowControlArea::Max,
                    false,
                ))
                .child(win_btn(
                    &pal,
                    "title-close",
                    "close",
                    WindowControlArea::Close,
                    true,
                )),
        )
}

/// `.icon-btn`（34×34，图标 18px）
fn icon_btn(
    pal: &Palette,
    id: &'static str,
    icon: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pal = *pal;
    div()
        .id(SharedString::from(id))
        .group(SharedString::from(id))
        .w(px(34.0))
        .h(px(34.0))
        .flex()
        .items_center()
        .justify_center()
        .radius(tokens::R_FULL)
        .cursor_pointer()
        .text_color(pal.on_surface_var)
        .hover(move |s| s.bg(pal.surface_2).text_color(pal.on_surface))
        .active(move |s| s.bg(pal.surface_3))
        .on_click(on_click)
        .child(icons::titlebar_hover(
            icon,
            18.0,
            pal.on_surface_var,
            pal.on_surface,
            id,
            &format!("{id}-ico"),
        ))
}

/// `.icon-btn.win`（40×34）。窗口控制区由平台处理，按钮上不能再挂点击事件。
fn win_btn(
    pal: &Palette,
    id: &'static str,
    icon: &'static str,
    area: WindowControlArea,
    danger: bool,
) -> impl IntoElement {
    let pal = *pal;
    div()
        .id(SharedString::from(id))
        .group(SharedString::from(id))
        .w(px(40.0))
        .h(px(34.0))
        .flex()
        .items_center()
        .justify_center()
        .radius(tokens::R_XS)
        .text_color(pal.on_surface_var)
        .window_control_area(area)
        .hover(move |s| {
            if danger {
                s.bg(tokens::c(0xC42B1C)).text_color(tokens::c(0xFFFFFF))
            } else {
                s.bg(pal.surface_2).text_color(pal.on_surface)
            }
        })
        .child(icons::titlebar_hover(
            icon,
            18.0,
            pal.on_surface_var,
            if danger {
                tokens::c(0xFFFFFF)
            } else {
                pal.on_surface
            },
            id,
            &format!("{id}-ico"),
        ))
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::tokens::set_anim_enabled(!(if self.settings_open { self.settings_draft.reduce_animations } else { self.settings.reduce_animations }));
        self.drain_bg(window, cx);
        let size = window.viewport_size();
        self.viewport = (f32::from(size.width), f32::from(size.height));

        let pal = self.palette();
        let dark = pal.dark;
        let sig = format!("{}|{}|{}|{}", dark, self.settings.theme, self.settings.seed, self.settings.corner_scale);
        if self.last_theme_sig != sig {
            crate::ui_form::sync_gpui_theme(&pal, cx);
            self.last_theme_sig = sig;
        }
        let entity = cx.entity().downgrade();

        // 预计算各服务的 logo 本地路径、主题色与更新信息（供 rail 与详情页使用）
        let mut logo_paths = std::collections::HashMap::new();
        let mut accents = std::collections::HashMap::new();
        for d in &self.defs {
            if let Some(lp) = self.logo_path(&d.id, d) {
                logo_paths.insert(d.id.to_lowercase(), lp);
            }
            let ov = crate::drawer::find_ov(&self.overrides, &d.id);
            let (_, _, _, _, accent_hex) = self.logo_svc.effective_pair(d, ov, dark);
            if let Some(hex) = accent_hex {
                if let Some(c) = tokens::parse_hex(&hex) {
                    let hc = if pal.dark { tokens::c(c) } else { tokens::c(tokens::darken_hex(c, 0.40)) };
                    let _ = hc;
                    accents.insert(d.id.to_lowercase(), hex);
                }
            }
        }
        let update_states = self.update_mgr.updates();

        // ---- 进程页搜索框（输入实体缓存在 Root.inputs，跨帧保留；仅在进程页创建）
        let mut proc_search = None;
        let mut proc_query = String::new();
        if !self.settings_open && self.selected.as_deref() == Some("__procs") {
            let ent = crate::ui_form::input_ent(
                self,
                "procs:search",
                window,
                cx,
                "",
                ail_core::i18n::tr("搜索进程名 / PID / 服务…"),
                false,
            );
            if self.proc_search_sub.is_none() {
                let sub = cx.observe(&ent, |_root, _ent, cx| {
                    cx.notify();
                });
                self.proc_search_sub = Some(sub);
            }
            proc_query = crate::ui_form::val_of(self, cx, "procs:search").trim().to_lowercase();
            proc_search = Some(ent);
        }

        // ---- 主区内容
        let main_el = if self.settings_open {
            crate::settings_page::render(self, &pal, &entity, window, cx)
        } else if self.selected.as_deref() == Some("__remote") {
            crate::page_remote::render(self, &pal, &entity, window, cx)
        } else {
            let view = View {
                pal: &pal,
                defs: &self.defs,
                statuses: &self.statuses,
                snap: &self.snap,
                hist: &self.hist,
                settings: &self.settings,
                hw: self.hw.as_ref(),
                hw_loading: self.hw_loading,
                hw_error: &self.hw_error,
                proc_sort: &self.proc_sort,
                proc_dir: self.proc_dir,
                selected: self.selected.as_deref(),
                entity: entity.clone(),
                log_lines: &self.log_lines,
                log_scroll: &self.log_scroll,
                overrides: &self.overrides,
                logo_paths: &logo_paths,
                accents: &accents,
                update_states: &update_states,
                proc_search,
                proc_query,
            };
            pages::main(&view)
        };

        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(pal.bg)
            .font_family(tokens::FONT)
            .text_size(px(14.0))
            .text_color(pal.on_surface)
            .child(titlebar(&pal, dark, &entity))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .px(px(8.0))
                    .pb(px(8.0))
                    .gap(px(8.0))
                    .child(rail::rail(
                        &pal,
                        &self.defs,
                        &self.statuses,
                        self.selected.as_deref(),
                        &self.updates,
                        &self.overrides,
                        &logo_paths,
                        &entity,
                    ))
                    .child(
                        div()
                            .id(SharedString::from(if self.settings_open {
                                format!("main-view-set-{}", self.settings_tab)
                            } else {
                                format!("main-view-sel-{}", self.selected.as_deref().unwrap_or("__overview"))
                            }))
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .bg(pal.surface)
                            .radius(tokens::R_L)
                            .flex()
                            .flex_col()
                            .relative()
                            .overflow_hidden()
                            .child(if crate::tokens::anim_enabled() {
                                div()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .min_w(px(0.0))
                                    .w_full()
                                    .relative()
                                    .child(if crate::tokens::anim_enabled() {
                                        div().w_full().flex_1().min_w(px(0.0)).min_h(px(0.0)).h_full().child(main_el).with_animation(
                                            SharedString::from(if self.settings_open {
                                                format!("page-anim-set-{}", self.settings_tab)
                                            } else {
                                                format!("page-anim-sel-{}", self.selected.as_deref().unwrap_or("__overview"))
                                            }),
                                            Animation::new(Duration::from_millis(220)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                                            |el, delta| el.opacity(0.25 + 0.75 * delta).left(px(14.0 * (1.0 - delta))),
                                        ).into_any_element()
                                    } else { main_el })
                                    .into_any_element()
                            } else {
                                div().flex_1().min_h(px(0.0)).w_full().child(main_el).into_any_element()
                            }),
                    ),
            );

        if let Some(drawer_el) = crate::drawer::render(self, &pal, &entity, window, cx) {
            root = root.child(drawer_el);
        }
        if let Some(modal_el) = crate::modals::render(self, &pal, &entity, window, cx) {
            root = root.child(modal_el);
        }

        if !self.toasts.is_empty() {
            root = root.child(overlays::toasts(&pal, &self.toasts));
        }
        if let Some(menu) = &self.ctx {
            root = root.child(overlays::dismiss(&entity));
            root = root.child(overlays::ctx_menu(&pal, menu, &entity));
        }
        if let Some(menu) = &self.proc_ctx {
            root = root.child(overlays::dismiss(&entity));
            root = root.child(overlays::proc_menu(&pal, menu, &entity));
        }

        root
    }
}
