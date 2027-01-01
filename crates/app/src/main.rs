#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AILancher（Rust 重写版）入口。
//!
//! 启动顺序：解析路径 → 读配置与服务定义 → 起运行器轮询与监控线程 → 建窗口 → 起托盘线程。

mod app_update;
mod config_form;
mod defs_watch;
mod download_win;
mod drawer;
mod float_net;
mod icons;
mod jobs;
mod modals;
mod mobile_host;
mod overlays;
mod page_hw;
mod page_net;
mod page_procs;
mod page_remote;
mod page_svc;
mod pages;
mod rail;
mod settings_page;
mod shell;
mod svc_modal;
mod tokens;
mod tray;
mod ui_form;
mod util;
mod widgets;
mod win_dialog;

use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use arc_gpui::gpui_kit::{
    App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};

use ail_core::config::ConfigStore;
use ail_core::monitor::Monitor;
use ail_core::paths::AppPaths;
use ail_core::runner::ServiceRunner;

use shell::{Root, ToastLevel};

static CLOSE_PENDING: AtomicBool = AtomicBool::new(false);

pub fn take_close_pending() -> bool {
    CLOSE_PENDING.swap(false, Ordering::SeqCst)
}

pub fn fmt_bytes(n: u64) -> String {
    pages::fmt_bytes(n as f64)
}

fn is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

/// 每进程网速依赖 ETW，必须以管理员身份运行；启动时若发现没有提权，就通过 UAC 重新拉起自己。
fn ensure_elevated_or_relaunch() -> bool {
    if std::env::var("AIL_NO_ELEVATE").map(|v| v == "1").unwrap_or(false) || is_elevated() {
        return false;
    }
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let dir_w: Vec<u16> = exe
        .parent()
        .map(|p| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect())
        .unwrap_or_else(|| vec![0]);
    let verb: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let r = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(exe_w.as_ptr()), None, PCWSTR(dir_w.as_ptr()), SW_SHOWNORMAL) };
    // ShellExecute 返回值 > 32 表示成功；用户取消 UAC 则返回 <= 32，此时不再继续启动无权进程。
    (r.0 as isize) > 32
}

fn main() {
    let paths = AppPaths::from_exe();
    ail_core::applog::init(paths.log_dir().join("app.log"));
    ail_core::applog::install_panic_hook();
    let exe_str = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    ail_core::applog::info(format!(
        "AILancher {} starting pid={} elevated={} exe={} args={:?}",
        env!("CARGO_PKG_VERSION"), std::process::id(), is_elevated(), exe_str, std::env::args().collect::<Vec<_>>()
    ));
    if ensure_elevated_or_relaunch() {
        ail_core::applog::info("not elevated: relaunching with UAC");
        return;
    }
    // 旧版图标缓存在 data/logos；启动时迁移到 config/schemas/icons，与模板同目录树。
    paths.migrate_legacy_logos();

    let store = ConfigStore::new(paths.clone());
    let mut settings = store.load_settings();
    // 截图 / 自动化用的环境变量钩子（不影响正常启动）。
    if let Ok(t) = std::env::var("AIL_THEME") {
        if !t.is_empty() {
            settings.theme = t;
        }
    }
    if let Ok(s) = std::env::var("AIL_SEED") {
        if !s.is_empty() {
            settings.seed = s;
        }
    }
    if let Ok(l) = std::env::var("AIL_LANG") {
        if !l.trim().is_empty() {
            settings.language = ail_core::i18n::normalize_lang(&l).to_string();
        }
    }
    ail_core::i18n::set_lang(&settings.language);
    let defs = store.load_services();
    let overrides = store.load_overrides();
    ail_core::applog::info(format!("loaded settings, {} service definitions, {} overrides", defs.len(), overrides.services.len()));

    let runner = ServiceRunner::new(paths.clone(), None);
    runner.set_overrides(overrides);
    runner.sync_defs(defs.clone());
    runner.spawn_poller();

    let monitor = Monitor::new(runner.clone());
    monitor.spawn();

    let offscreen = std::env::var("AIL_OFFSCREEN").map(|v| v == "1").unwrap_or(false);
    // 支持 `--tray` / `--hidden` 隐式启动：只创建托盘与悬浮窗，不显示主窗口，避免开机自启或后台重启时抢前台。
    let start_hidden = std::env::var("AIL_START_HIDDEN").map(|v| v == "1").unwrap_or(false)
        || std::env::args().any(|a| a == "--tray" || a == "--hidden");

    arc_gpui::gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit_init(cx);
        let win_bounds = if offscreen {
            WindowBounds::Windowed(Bounds {
                origin: point(px(-4000.0), px(-4000.0)),
                size: size(px(1280.0), px(820.0)),
            })
        } else {
            WindowBounds::centered(None, size(px(1280.0), px(820.0)), cx)
        };
        let options = WindowOptions {
            window_bounds: Some(win_bounds),
            window_min_size: Some(size(px(960.0), px(600.0))),
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: None,
            }),
            is_resizable: true,
            is_minimizable: true,
            show: !start_hidden,
            ..Default::default()
        };

        let paths2 = paths.clone();
        let store2 = store.clone();
        let runner2 = runner.clone();
        let monitor2 = monitor.clone();
        let settings2 = settings.clone();
        let defs2 = defs.clone();

        arc_gpui::gpui_kit::open_window(options, cx, move |window, cx| {

            window.set_window_title("AILancher");
            if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(window) {
                if let raw_window_handle::RawWindowHandle::Win32(wh) = h.as_raw() {
                    let hwnd = wh.hwnd.get();
                    tray::set_main_hwnd(hwnd);
                    tray::apply_window_icon(hwnd);
                }
            }

            let root = cx.new(|cx| {
                Root::new(cx, paths2, store2, runner2, monitor2, settings2, defs2)
            });


            let force_q = root.read(cx).force_quit.clone();
            let min_f = root.read(cx).minimize_flag.clone();
            window.on_window_should_close(cx, move |_window, _cx| {
                if force_q.load(Ordering::SeqCst) {
                    return true;
                }
                if min_f.load(Ordering::SeqCst) {
                    tray::hide_main_window();
                    return false;
                }
                CLOSE_PENDING.store(true, Ordering::SeqCst);
                false
            });


            if let Ok(id) = std::env::var("AIL_SELECT") {
                if !id.is_empty() {
                    root.update(cx, |r, cx| {
                        r.select(&id);
                        cx.notify();
                    });
                }
            }
            if let Ok(id) = std::env::var("AIL_CTX") {
                if !id.is_empty() {
                    root.update(cx, |r, cx| {
                        r.open_ctx(&id, point(px(300.0), px(300.0)), cx);
                    });
                }
            }
            if let Ok(text) = std::env::var("AIL_TOAST") {
                if !text.is_empty() {
                    root.update(cx, |r, cx| {
                        r.toast(text, ToastLevel::Info, cx);
                    });
                }
            }
            if std::env::var("AIL_SETTINGS").map(|v| !v.is_empty()).unwrap_or(false) {
                let tab = std::env::var("AIL_SETTINGS_TAB").unwrap_or_else(|_| "appearance".into());
                root.update(cx, |r, cx| r.open_settings_tab(&tab, cx));
            }
            if let Ok(id) = std::env::var("AIL_OPEN_DRAWER") {
                if !id.is_empty() {
                    root.update(cx, |r, cx| {
                        r.select(&id);
                        crate::drawer::open(r, &id, cx);
                        cx.notify();
                    });
                }
            }
            if let Ok(kind) = std::env::var("AIL_MODAL") {
                let sel = std::env::var("AIL_SELECT").unwrap_or_else(|_| root.read(cx).defs.first().map(|d| d.id.clone()).unwrap_or_default());
                root.update(cx, |r, rcx| {
                    use crate::modals::{
                        DeleteSvcState, Modal, NewConfigModalState, VersionModalState,
                    };
                    match kind.as_str() {
                        "delete" => r.modal = Some(Modal::DeleteSvc(DeleteSvcState { id: sel, busy: false })),
                        "config" => {
                            let target = r.defs.iter().find(|d| d.id.eq_ignore_ascii_case(&sel)).cloned().or_else(|| r.defs.iter().find(|d| d.config_files.as_ref().map(|f| !f.is_empty()).unwrap_or(false)).cloned());
                            if let Some(d) = target {
                                let want = std::env::var("AIL_CONFIG_KEY").unwrap_or_default();
                                let cf = d
                                    .config_files
                                    .as_ref()
                                    .and_then(|f| f.iter().find(|c| !want.is_empty() && c.key == want).or_else(|| f.first()))
                                    .cloned();
                                if let Some(cf) = cf {
                                    r.open_config_modal(&d.id, &cf.key, window, rcx);
                                }
                            }
                        }
                        "newconfig" => r.modal = Some(Modal::NewConfig(NewConfigModalState::new(&sel))),
                        "version" => {
                            r.modal = Some(Modal::Version(VersionModalState { svc_id: sel, sel_tag: None }));
                        }
                        "check" => r.modal = Some(Modal::Check),
                        "history" => r.open_history(rcx),
                        "selfupdate" => {
                            let info = ail_core::updates::SelfUpdateInfo {
                                current: env!("CARGO_PKG_VERSION").into(),
                                latest: "1.6.14".into(),
                                tag: "v1.6.14".into(),
                                name: "AILancher v1.6.14".into(),
                                html_url: "https://github.com/zkfpk6/AILancher/releases/tag/v1.6.14".into(),
                                published_at: "2026-12-28T08:00:00Z".into(),
                                notes: "修复若干问题并改进更新体验。".into(),
                                has_update: true,
                                asset_name: Some("AILancher-v1.6.14-win64.zip".into()),
                                asset_url: Some("https://example.invalid/AILancher-v1.6.14-win64.zip".into()),
                                asset_size: 11_325_416,
                            };
                            r.modal = Some(crate::modals::Modal::SelfUpdate(crate::modals::SelfUpdateModalState {
                                info: Some(info),
                                installing: true,
                                phase: 1,
                                downloaded: 6_800_000,
                                total: 11_325_416,
                                speed_bps: 2_450_000.0,
                                install_msg: ail_core::tf!("正在下载并安装 v{}，请勿关闭应用…", "1.6.14"),
                                ..Default::default()
                            }));
                        }
                        "release" => {
                            r.open_release(rcx);
                            if std::env::var("AIL_RELEASE_FAKE").map(|v| v == "1").unwrap_or(false) {
                                if let Some(Modal::Release(st)) = r.modal.as_mut() {
                                    let names = (1..=28)
                                        .map(|i| ail_core::tf!("示例长名字进程-{i:02}-用于验证结果列表可以完整滚动显示"))
                                        .collect();
                                    st.result = Some(ail_core::memrel::ReleaseResult {
                                        mode: "full".into(),
                                        before: 31_500_000_000,
                                        after: 25_100_000_000,
                                        freed: 6_400_000_000,
                                        killed: 28,
                                        killed_names: names,
                                        trimmed: 284,
                                        message: Some(ail_core::i18n::tr("已结束后台示例进程并回收工作集。这里是一段较长的说明，用来让结果卡片超过弹窗可视高度，验证内容能够滚动而不是被底部按钮遮住。").into()),
                                    });
                                }
                            }
                        }
                        "notes" => r.modal = Some(Modal::Notes),
                        "quit" => r.modal = Some(Modal::Quit),
                        "newsvc" => r.open_new_service_modal(rcx),
                        "editsvc" => r.open_edit_service_modal(&sel, rcx),
                        _ => {}
                    }
                    rcx.notify();
                });
            }

            // 独立下载窗口截图 / 自动化钩子：AIL_DOWNLOAD_DEMO=running|done|failed。
            if let Ok(demo) = std::env::var("AIL_DOWNLOAD_DEMO") {
                if !demo.is_empty() {
                    root.update(cx, |r, rcx| {
                        let task = crate::download_win::TaskHandle::new();
                        let source = crate::download_win::DownloadSource::Task(task.clone());
                        r.open_download_window(
                            "部署 LibreTV".into(),
                            "目标目录：E:\\AILancher\\rust\\app\\data\\apps\\libretv".into(),
                            source,
                            rcx,
                        );
                        let mode = demo.clone();
                        std::thread::spawn(move || {
                            task.stage("正在下载 libretv-linux-amd64.tar.gz", Some(0.0));
                            task.log("$ GET https://github.com/LibreSpark/LibreTV/releases/latest -> C:\\Temp\\libretv.tar.gz");
                            for i in 1..=4u64 {
                                let done = i * 2_450_000;
                                task.progress(done, Some(9_800_000));
                                task.log(format!("下载块 {i}/4 完成：{}", crate::fmt_bytes(done)));
                                std::thread::sleep(std::time::Duration::from_millis(450));
                            }
                            task.log("已下载 libretv-linux-amd64.tar.gz（9.35 MB）");
                            if mode == "downloading" {
                                task.log("$ GET https://github.com/LibreSpark/LibreTV/releases/latest");
                                loop {
                                    for p in [3_000_000u64, 4_600_000, 6_200_000, 7_900_000, 9_300_000] {
                                        task.progress(p, Some(9_800_000));
                                        std::thread::sleep(std::time::Duration::from_millis(450));
                                    }
                                }
                            }
                            task.stage("正在解压并安装发布包", None);
                            task.log("$ tar.exe -xf libretv.tar.gz -C data\\apps\\libretv");
                            task.log("node server.js --host 0.0.0.0 --port 8081");
                            std::thread::sleep(std::time::Duration::from_millis(400));
                            task.stage("正在执行准备命令（1/1）", None);
                            task.log("$ cmd.exe /D /C echo 准备 Node 环境");
                            task.log("准备 Node 环境");
                            match mode.as_str() {
                                "done" => {
                                    task.log("已写入服务配置");
                                    task.finish(true, "已部署到 data\\apps\\libretv，可执行文件 node.exe");
                                }
                                "failed" => {
                                    task.finish(false, "git clone 失败（退出码 128）：repository not found");
                                }
                                _ => {}
                            }
                        });
                        rcx.notify();
                    });
                }
            }


            // 流量悬浮窗：默认开启，离屏测试仅在显式 AIL_FLOAT_TEST=1 时创建

            let _ = root.update(cx, |r, cx| crate::float_net::init_float(r, cx));


            root
        })
        .expect("failed to open window");

        if !offscreen || std::env::var("AIL_TRAY_TEST").map(|v| v == "1").unwrap_or(false) {
            tray::spawn();
        }
    });
}

fn gpui_kit_init(cx: &mut App) {
    arc_gpui::gpui_kit::init(cx);
}

/// 链式条件构建小工具（GPUI 自带 util::FluentBuilder 未公开，这里补一个等价实现）。
pub trait FluentBuilder: Sized {
    fn when(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }
}
impl<T: Sized> FluentBuilder for T {}

pub fn parse_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

pub fn parse_env_lines(raw: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') { continue; }
        if let Some(eq) = l.find('=') {
            let k = l[..eq].trim().to_string();
            let v = l[eq + 1..].trim().to_string();
            if !k.is_empty() { out.insert(k, v); }
        }
    }
    out
}
