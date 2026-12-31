//! Android 控制台触发 Windows 本体自更新。
//!
//! 与电脑端「关于 → 检查更新」复用同一套 `updates::check_self_update` /
//! `updates::install_self_update`，不另建更新源。手机只负责发起与观察，
//! 下载、校验、替换 exe、重启仍由 Windows 进程自己完成。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use ail_core::models::AppSettings;
use ail_core::runner::ServiceRunner;
use ail_core::updates::{self, SelfUpdateInfo};
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Checking,
    Available,
    UpToDate,
    Downloading,
    Installing,
    Restarting,
    Error,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Checking => "checking",
            Phase::Available => "available",
            Phase::UpToDate => "up-to-date",
            Phase::Downloading => "downloading",
            Phase::Installing => "installing",
            Phase::Restarting => "restarting",
            Phase::Error => "error",
        }
    }

    fn busy(self) -> bool {
        matches!(self, Phase::Checking | Phase::Downloading | Phase::Installing | Phase::Restarting)
    }
}

struct State {
    phase: Phase,
    info: Option<SelfUpdateInfo>,
    downloaded: u64,
    total: Option<u64>,
    stage: String,
    error: String,
    started_at: u64,
    finished_at: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            info: None,
            downloaded: 0,
            total: None,
            stage: String::new(),
            error: String::new(),
            started_at: 0,
            finished_at: 0,
        }
    }
}

pub struct SelfUpdateController {
    runner: Arc<ServiceRunner>,
    settings: Arc<RwLock<AppSettings>>,
    state: Mutex<State>,
    current_exe: PathBuf,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl SelfUpdateController {
    pub fn new(runner: Arc<ServiceRunner>, settings: Arc<RwLock<AppSettings>>) -> Arc<Self> {
        let current_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ailauncher.exe"));
        Arc::new(Self { runner, settings, state: Mutex::new(State::default()), current_exe })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 发起检查；立即返回，进度通过 `status()` 轮询。
    pub fn check(self: &Arc<Self>) -> Result<Value, String> {
        {
            let mut s = self.lock();
            if s.phase.busy() {
                return Err("update-busy".into());
            }
            s.phase = Phase::Checking;
            s.error.clear();
            s.stage = "check".into();
            s.downloaded = 0;
            s.total = None;
            s.started_at = now_ms();
            s.finished_at = 0;
        }
        let settings = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let this = self.clone();
        let _ = std::thread::Builder::new().name("ail-app-update-check".into()).spawn(move || {
            let current = env!("CARGO_PKG_VERSION");
            let result = updates::check_self_update(&settings, current);
            let mut s = this.lock();
            s.finished_at = now_ms();
            match result {
                Ok(info) => {
                    s.phase = if info.has_update { Phase::Available } else { Phase::UpToDate };
                    s.info = Some(info);
                    s.stage = "checked".into();
                    s.error.clear();
                }
                Err(e) => {
                    s.phase = Phase::Error;
                    s.error = e.clone();
                    s.stage = "check-failed".into();
                    ail_core::applog::warn(&format!("[app-update] 手机端检查更新失败：{e}"));
                }
            }
        });
        Ok(self.status())
    }

    /// 安装已检查到的更新。成功后替换 exe，拉起新进程并退出当前进程。
    pub fn install(self: &Arc<Self>) -> Result<Value, String> {
        let info = {
            let mut s = self.lock();
            if s.phase.busy() {
                return Err("update-busy".into());
            }
            let Some(info) = s.info.clone() else {
                return Err("no-update-info".into());
            };
            if !info.has_update {
                return Err("already-latest".into());
            }
            if info.asset_url.as_deref().unwrap_or("").trim().is_empty() {
                return Err("no-asset".into());
            }
            s.phase = Phase::Downloading;
            s.error.clear();
            s.downloaded = 0;
            s.total = if info.asset_size > 0 { Some(info.asset_size as u64) } else { None };
            s.stage = "download".into();
            s.started_at = now_ms();
            s.finished_at = 0;
            info
        };
        let settings = self.settings.read().unwrap_or_else(|e| e.into_inner()).clone();
        let this = self.clone();
        let _ = std::thread::Builder::new().name("ail-app-update-install".into()).spawn(move || {
            let progress = {
                let this = this.clone();
                move |done: u64, total: Option<u64>| {
                    let mut s = this.lock();
                    if !matches!(s.phase, Phase::Downloading | Phase::Installing) {
                        return;
                    }
                    s.downloaded = done;
                    s.total = total.or(s.total);
                }
            };
            let stage = {
                let this = this.clone();
                move |stage: &'static str| {
                    let mut s = this.lock();
                    if matches!(s.phase, Phase::Downloading | Phase::Installing) {
                        s.phase = if stage == "download" { Phase::Downloading } else { Phase::Installing };
                        s.stage = stage.to_string();
                    }
                }
            };
            let log = |line: &str| ail_core::applog::info(line);
            let result = updates::install_self_update(
                &settings,
                &info,
                &this.current_exe,
                &progress,
                &stage,
                &log,
            );
            let mut s = this.lock();
            match result {
                Ok(done) => {
                    s.phase = Phase::Restarting;
                    s.stage = "restart".into();
                    s.downloaded = s.total.unwrap_or(s.downloaded);
                    s.finished_at = now_ms();
                    s.error.clear();
                    drop(s);
                    let exe = done.exe_path.clone();
                    if let Err(e) = crate::jobs::spawn_restart_after_update(&exe) {
                        let mut s = this.lock();
                        s.phase = Phase::Error;
                        s.error = format!("重启失败：{e}");
                        s.stage = "restart-failed".into();
                        return;
                    }
                    ail_core::applog::info("[app-update] 手机端已触发本体更新，准备重启");
                    // 与电脑端退出路径一致：先停服务再退出，避免留下孤儿进程。
                    this.runner.stop_all();
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    std::process::exit(0);
                }
                Err(e) => {
                    s.phase = Phase::Error;
                    s.error = e.clone();
                    s.stage = "install-failed".into();
                    s.finished_at = now_ms();
                    ail_core::applog::warn(&format!("[app-update] 手机端安装更新失败：{e}"));
                }
            }
        });
        Ok(self.status())
    }

    pub fn status(&self) -> Value {
        let s = self.lock();
        let info = s.info.as_ref();
        let percent = match (s.total, s.downloaded) {
            (Some(total), done) if total > 0 => ((done.min(total) * 100) / total) as u32,
            _ => 0,
        };
        json!({
            "current": env!("CARGO_PKG_VERSION"),
            "phase": s.phase.as_str(),
            "stage": s.stage,
            "error": s.error,
            "downloaded": s.downloaded,
            "total": s.total,
            "percent": percent,
            "startedAt": s.started_at,
            "finishedAt": s.finished_at,
            "latest": info.map(|i| i.latest.clone()).unwrap_or_default(),
            "tag": info.map(|i| i.tag.clone()).unwrap_or_default(),
            "publishedAt": info.map(|i| i.published_at.clone()).unwrap_or_default(),
            "notes": info.map(|i| i.notes.clone()).unwrap_or_default(),
            "hasUpdate": info.map(|i| i.has_update).unwrap_or(false),
            "assetName": info.and_then(|i| i.asset_name.clone()).unwrap_or_default(),
            "assetSize": info.map(|i| i.asset_size).unwrap_or(0),
            "htmlUrl": info.map(|i| i.html_url.clone()).unwrap_or_default(),
        })
    }
}
