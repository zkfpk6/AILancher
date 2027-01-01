//! 后台任务封装：网络/磁盘重活放到 background_executor，结果经 `Root.bg_queue` 在 UI 线程 `Render` 顶部统一应用。

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool as ProgAtomicBool, AtomicU64, AtomicU8, Ordering as ProgOrdering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_core::{ai, command, logos, lookup, memrel, models, svcgen};
use arc_gpui::gpui_kit::{Context, Window};

use crate::modals::{HistoryModalState, Modal, ReleaseModalState};
use crate::shell::{Root, ToastLevel};
use crate::ui_form as uf;

pub enum BgMsg {
    TokenDone(ai::TokenCheckResult),
    BasaltDone(ai::BasaltAiConfigResult),
    ModelsDone(ai::AiListModelsResult),
    TestDone(ai::AiTestResult),
    ProbeDone { seq: u64, path: String, res: Result<svcgen::ServiceProbeResult, String> },
    LookupDone { seq: u64, res: lookup::OnlineLookupResult },
    AiSvcDone { seq: u64, mode: String, id: Option<String>, resp: ai::AiAnalyzeResponse },
    ReleaseDone(memrel::ReleaseResult),
    LogoReloaded { id: String },
    CfgSaved { key: String, ok: bool, msg: String },
    LogosBatchDone { loaded: usize },
    SvcSaved { ok: bool, id: Option<String>, message: String, warnings: Vec<String> },
    /// 原生文件/目录对话框在后台线程返回后，把结果写回指定输入框。
    Picked { key: String, path: Option<String>, probe: bool },
    /// 一键部署（克隆 + 构建 + 回填）完成。
    DeployDone { id: String, ok: bool, msg: String },
    /// 后台执行服务启动/停止/重启后的结果（避免 runner 等端口时阻塞 UI 线程）。
    SvcActionDone { id: String, action: String, ok: bool, msg: String },
    /// 关于页「检查更新」：GitHub 上 AILancher 最新 Release 的查询结果。
    SelfUpdateDone(Result<ail_core::updates::SelfUpdateInfo, String>),
    /// 启动时自动检查 AILancher 自身更新（发现新版本后弹窗，失败静默）。
    SelfUpdateAutoDone(Result<ail_core::updates::SelfUpdateInfo, String>),
    /// 一键下载并就地安装 AILancher 自身更新。
    SelfUpdateInstallDone(Result<ail_core::updates::SelfUpdateInstallResult, String>),
    /// GitHub 镜像站逐项测试结果。
    MirrorTestDone((bool, String)),
    /// 从 GitHub 拉取/刷新模板与图标。
    TemplatesSynced(Result<ail_core::templates::TemplateSyncSummary, String>, bool),
    /// 模板同步进度（阶段文字、已完成、总数）。
    TemplateSyncProgress { text: String, done: usize, total: usize },
}

impl Root {
    /// 在后台线程弹出系统文件/目录选择框，避免在 UI 线程同步跑 COM 消息泵把程序带崩。
    pub fn pick_path_async(&mut self, key: String, folder: bool, title: &str, cx: &mut Context<Root>) {
        let title = title.to_string();
        spawn_bg(cx, move || {
            let path = crate::win_dialog::pick(folder, &title);
            BgMsg::Picked { key, path, probe: false }
        });
    }

    /// 新增服务「快速导入」选路径：后台弹窗，返回后自动触发探测识别。
    pub fn pick_service_path_async(&mut self, key: String, folder: bool, title: &str, window: &mut Window, cx: &mut Context<Root>) {
        let _ = window;
        let title = title.to_string();
        spawn_bg(cx, move || {
            let path = crate::win_dialog::pick(folder, &title);
            BgMsg::Picked { key, path, probe: true }
        });
    }

    /// 在后台线程执行模板一键部署，进度与命令详情显示在独立窗口，完成后刷新服务并提示。
    pub fn deploy_service_async(&mut self, id: &str, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id.eq_ignore_ascii_case(id)).cloned() else {
            self.toast(ail_core::i18n::tr("找不到该服务"), ToastLevel::Error, cx);
            return;
        };
        if let Some(cur) = self.deploying.as_deref() {
            self.toast(ail_core::tf!("已有部署任务进行中（{cur}），请等待完成后再试"), ToastLevel::Info, cx);
            return;
        }
        self.deploying = Some(def.id.clone());
        self.modal = None;
        self.svc_closing = false;
        let paths = self.paths.clone();
        let settings = self.settings.clone();
        let id_c = def.id.clone();
        let name = if def.name.trim().is_empty() { def.id.clone() } else { def.name.clone() };
        let dir = ail_core::deploy::target_dir(&def, &paths);
        let task = crate::download_win::TaskHandle::new();
        let source = crate::download_win::DownloadSource::Task(task.clone());
        self.open_download_window(
            ail_core::tf!("部署 {}", name),
            ail_core::tf!("目标目录：{}", dir.display()),
            source,
            cx,
        );
        let task_bg = task.clone();
        let task_emit = task_bg.clone();
        let (tx, rx) = std::sync::mpsc::channel::<BgMsg>();
        let _ = std::thread::Builder::new()
            .name("ail-deploy".into())
            .spawn(move || {
                let res = ail_core::deploy::deploy_service_with_events(
                    &def,
                    &paths,
                    &settings,
                    &move |ev| task_emit.apply_event(ev),
                );
                let msg = match res {
                    Ok(msg) => {
                        ail_core::applog::info(format!("deploy {id_c} ok: {msg}"));
                        task_bg.finish(true, msg.clone());
                        BgMsg::DeployDone { id: id_c, ok: true, msg }
                    }
                    Err(e) => {
                        ail_core::applog::error(format!("deploy {id_c} failed: {e}"));
                        task_bg.finish(false, e.clone());
                        BgMsg::DeployDone { id: id_c, ok: false, msg: e }
                    }
                };
                let _ = tx.send(msg);
            });
        // 部署跑在独立线程里，界面用异步定时器轮询完成消息，不能阻塞 background_executor。
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            match rx.try_recv() {
                Ok(msg) => {
                    let _ = this.update(cx, |r, rcx| {
                        r.bg_queue.push(msg);
                        rcx.notify();
                    });
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
        cx.notify();
    }

    /// 启动服务更新安装：关闭版本弹窗，打开独立下载窗口展示进度与命令详情。
    pub fn start_service_update(
        &mut self,
        id: &str,
        tag: Option<String>,
        cx: &mut Context<Root>,
    ) {
        let u = self.update_mgr.get(id);
        if u.installing {
            return;
        }
        let name = self
            .defs
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(id))
            .map(|d| {
                if d.name.trim().is_empty() {
                    d.id.clone()
                } else {
                    d.name.clone()
                }
            })
            .unwrap_or_else(|| id.to_string());
        let target = tag
            .as_deref()
            .or(u.latest.as_deref())
            .unwrap_or("")
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let current = u
            .current
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let subtitle = if current.is_empty() {
            if target.is_empty() {
                ail_core::i18n::tr("正在安装新版本").to_string()
            } else {
                format!("v{target}")
            }
        } else if target.is_empty() {
            format!("v{current}")
        } else {
            format!("v{current} → v{target}")
        };
        self.modal = None;
        self.svc_closing = false;
        self.update_mgr.install(id, tag);
        let source = crate::download_win::DownloadSource::ServiceUpdate {
            mgr: self.update_mgr.clone(),
            id: id.to_string(),
        };
        self.open_download_window(
            ail_core::tf!("更新 {}", name),
            subtitle,
            source,
            cx,
        );
        cx.notify();
    }

    /// 关于页「检查更新」：打开弹窗并立即在后台查询 GitHub 上 AILancher 的最新 Release。
    pub fn open_self_update_check(&mut self, cx: &mut Context<Root>) {
        self.modal = Some(Modal::SelfUpdate(crate::modals::SelfUpdateModalState {
            checking: true,
            ..Default::default()
        }));
        let settings = self.settings.clone();
        let cur = crate::shell::VERSION.to_string();
        spawn_bg(cx, move || {
            BgMsg::SelfUpdateDone(ail_core::updates::check_self_update(&settings, &cur))
        });
        cx.notify();
    }

    /// 启动时自动检查自身更新：仅在开启开关且允许联网时调用；失败静默，有新版时弹窗。
    pub fn start_startup_self_update_check(&mut self, cx: &mut Context<Root>) {
        if !self.settings.auto_check_self_update {
            return;
        }
        let settings = self.settings.clone();
        let cur = crate::shell::VERSION.to_string();
        spawn_bg(cx, move || {
            BgMsg::SelfUpdateAutoDone(ail_core::updates::check_self_update(&settings, &cur))
        });
    }

    /// 一键更新：下载当前 Release 资产、替换当前 exe 与内置模板，完成后自动重启应用。
    /// 进度条、速度与命令/步骤详情在独立的下载窗口中展示，旧弹窗立即关闭。
    pub fn start_self_update_install(&mut self, cx: &mut Context<Root>) {
        let Some(Modal::SelfUpdate(st)) = self.modal.as_ref() else { return };
        if self.self_update_running || st.checking {
            return;
        }
        let Some(info) = st.info.clone().filter(|i| i.has_update) else { return };
        if info.asset_url.as_deref().map(|u| u.trim().is_empty()).unwrap_or(true) {
            if let Some(Modal::SelfUpdate(st)) = self.modal.as_mut() {
                st.install_error = Some(ail_core::i18n::tr("该版本没有可下载的发布附件").to_string());
            }
            cx.notify();
            return;
        }
        self.pending_self_update = Some(info.clone());
        self.self_update_running = true;
        self.modal = None;
        self.svc_closing = false;
        let settings = self.settings.clone();
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ailauncher.exe"));
        let task = crate::download_win::TaskHandle::new();
        let source = crate::download_win::DownloadSource::Task(task.clone());
        let asset_label = info
            .asset_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("AILancher v{}", info.latest));
        self.open_download_window(
            ail_core::tf!("更新 AILancher 到 v{}", info.latest),
            ail_core::tf!("{} · 当前 v{}", asset_label, info.current),
            source,
            cx,
        );
        let task_bg = task.clone();
        let (tx, rx) = std::sync::mpsc::channel::<BgMsg>();
        let exe_bg = exe.clone();
        let info_bg = info.clone();
        let _ = std::thread::Builder::new()
            .name("ail-self-update".into())
            .spawn(move || {
                let progress_cb = |done: u64, total: Option<u64>| {
                    task_bg.progress(done, total);
                };
                let stage_cb = |stage: &'static str| {
                    let (text, pct) = match stage {
                        "extract" => (ail_core::i18n::tr("正在解压更新包").to_string(), None),
                        "install" => (ail_core::i18n::tr("正在安装新版本文件").to_string(), None),
                        "done" => (ail_core::i18n::tr("更新完成").to_string(), Some(100.0)),
                        _ => (ail_core::i18n::tr("正在下载更新包").to_string(), Some(0.0)),
                    };
                    task_bg.stage(text, pct);
                };
                let log_cb = |line: &str| task_bg.log(line);
                let res = ail_core::updates::install_self_update(
                    &settings,
                    &info_bg,
                    &exe_bg,
                    &progress_cb,
                    &stage_cb,
                    &log_cb,
                );
                let msg = match res {
                    Ok(done) => {
                        let msg = ail_core::tf!("v{} 已安装，正在自动重启…", done.version);
                        task_bg.finish(true, msg);
                        BgMsg::SelfUpdateInstallDone(Ok(done))
                    }
                    Err(e) => {
                        task_bg.finish(false, e.clone());
                        BgMsg::SelfUpdateInstallDone(Err(e))
                    }
                };
                let _ = tx.send(msg);
            })
            .map_err(|e| e.to_string())
            .ok();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            match rx.try_recv() {
                Ok(msg) => {
                    let _ = this.update(cx, |r, rcx| {
                        r.bg_queue.push(msg);
                        rcx.notify();
                    });
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
        cx.notify();
    }
}

/// 后台下载/安装阶段与 UI 共享的进度快照（原子变量，Worker 写、UI 100ms 读）。
#[derive(Default)]
pub struct SelfUpdateProgressShared {
    pub downloaded: AtomicU64,
    pub total: AtomicU64,
    /// 1 下载中，2 解压中，3 安装中，4 完成
    pub phase: AtomicU8,
    pub active: ProgAtomicBool,
}

/// 把 Token 检测结果整理成多行展示文本（不再把“匿名 60 次/小时”混进有效 Token 结果里）。
pub fn format_token_result(res: &ai::TokenCheckResult) -> String {
    if !res.ok {
        return res.message.clone();
    }
    let mut lines: Vec<String> = Vec::new();
    if res.has_token {
        let who = if res.login.is_empty() {
            ail_core::i18n::tr("Token 有效").to_string()
        } else if res.display_name.is_empty() {
            ail_core::tf!("Token 有效 · 账号 @{}", res.login)
        } else {
            ail_core::tf!("Token 有效 · 账号 @{}（{}）", res.login, res.display_name)
        };
        lines.push(who);
        if !res.token_type.is_empty() {
            let scopes = res.scopes.trim();
            let items: Vec<&str> = scopes.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            let scope_text = if !items.is_empty() {
                if items.len() > 6 {
                    ail_core::tf!("{} 等 {} 项", items[..4].join(", "), items.len())
                } else {
                    items.join(", ")
                }
            } else if res.token_type.contains("Fine-grained") {
                ail_core::i18n::tr("细粒度 Token（权限按仓库配置）").to_string()
            } else {
                ail_core::i18n::tr("未返回 scope 列表").to_string()
            };
            lines.push(ail_core::tf!("类型：{} · 权限：{}", res.token_type, scope_text));
        }
    } else {
        lines.push(ail_core::i18n::tr("未填写 Token · 当前按匿名访问").to_string());
    }
    let reset = if res.reset > 0 { ail_core::tf!(" · 重置于 {}", fmt_ts_local((res.reset as u64) * 1000)) } else { String::new() };
    lines.push(ail_core::tf!("Core 额度：{}/{} 次/小时{}", res.remaining, res.limit, reset));
    if res.search_limit > 0 {
        lines.push(ail_core::tf!("Search 额度：{}/{} 次/分钟", res.search_remaining, res.search_limit));
    }
    if res.graphql_limit > 0 {
        lines.push(ail_core::tf!("GraphQL 额度：{}/{} 次/小时", res.graphql_remaining, res.graphql_limit));
    }
    lines.join("\n")
}

fn encode_utf16le_base64(s: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn restart_after_update_script(exe: &str, dir: &str, old_pid: u32) -> String {
    let exe_ps = exe.replace('\'', "''");
    let dir_ps = dir.replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'SilentlyContinue'\r\n\
         $old = Get-Process -Id {old_pid} -ErrorAction SilentlyContinue\r\n\
         if ($old) {{ [void]$old.WaitForExit(30000) }}\r\n\
         Start-Sleep -Milliseconds 500\r\n\
         $self = $PSCommandPath\r\n\
         Remove-Item -LiteralPath $self -Force -ErrorAction SilentlyContinue\r\n\
         Set-Location -LiteralPath '{dir_ps}'\r\n\
         & '{exe_ps}'\r\n"
    )
}

/// 更新完成后延迟拉起新版本：用独立的隐藏 PowerShell 等待旧进程完全退出（停止服务可能耗时数秒），
/// 再以原工作目录启动新 exe。不经过 cmd.exe 的引号转义（Rust Command 会转义参数内引号，导致
/// `start "" "路径"` 解析失败/报错），也不固定 ping 延迟，避免旧进程尚未退出时新进程提前启动。
pub(crate) fn spawn_restart_after_update(exe_path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let exe = exe_path.trim().replace('"', "");
    let exe = exe.strip_prefix(r"\\?\").unwrap_or(&exe).to_string();
    if exe.is_empty() {
        return Err(ail_core::i18n::tr("可执行文件路径为空").into());
    }
    let old_pid = std::process::id();
    let dir = Path::new(&exe)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    // 用独立的临时 .ps1 启动：UTF-8 BOM 保证中文/特殊字符路径在 PowerShell 5.1 下正确解析；
    // 脚本直接用调用运算符 & 启动 exe，不走 cmd 引号转义，也不走 ShellExecute（避免
    // 路径被误解析时弹出「找不到 '\'」的系统错误框）。
    let script = restart_after_update_script(&exe, &dir, old_pid);
    let script_path = std::env::temp_dir().join(format!("ail-restart-{}.ps1", old_pid));
    let mut bytes = vec![0xEFu8, 0xBB, 0xBF];
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&script_path, bytes).map_err(|e| e.to_string())?;
    let script_str = script_path.to_string_lossy().to_string();
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_str,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn spawn_bg<F>(cx: &mut Context<Root>, work: F)
where
    F: FnOnce() -> BgMsg + Send + 'static,
{
    cx.spawn(async move |this, cx| {
        let msg = cx.background_executor().spawn(async move { work() }).await;
        this.update(cx, |r, rcx| {
            r.bg_queue.push(msg);
            rcx.notify();
        })
        .ok();
    })
    .detach();
}

fn tz_offset_secs() -> i64 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut tz = TIME_ZONE_INFORMATION::default();
        let r = GetTimeZoneInformation(&mut tz);
        let mut bias = tz.Bias as i64;
        if r == 2 {
            bias += tz.DaylightBias as i64;
        } else if r == 1 {
            bias += tz.StandardBias as i64;
        }
        -bias * 60
    }
}

fn append_template_sync_log(paths: &ail_core::paths::AppPaths, line: &str) {
    let dir = paths.log_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("templates-sync.log"))
    {
        let _ = writeln!(f, "[{}] {line}", chrono_like_now());
    }
}

fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{}", secs)
}

pub fn fmt_ts_local(ts_ms: u64) -> String {
    let secs = (ts_ms / 1000) as i64 + tz_offset_secs();
    let t = secs.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
}

pub fn local_ymd(ts_ms: u64) -> String {
    let secs = (ts_ms / 1000) as i64 + tz_offset_secs();
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

impl Root {
    pub fn settings_from_inputs(&self, cx: &arc_gpui::gpui_kit::App) -> models::AppSettings {
        let non_empty = |v: String| {
            let t = v.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        };
        let mut s = self.settings_draft.clone();
        s.ai_base_url = non_empty(uf::val_of(self, cx, "set:aiBaseUrl"));
        s.ai_api_key = non_empty(uf::val_of(self, cx, "set:aiApiKey"));
        s.ai_model = non_empty(uf::val_of(self, cx, "set:aiModel"));
        s.github_token = non_empty(uf::val_of(self, cx, "set:githubToken"));
        s.proxy_url = non_empty(uf::val_of(self, cx, "set:proxyUrl"));
        s
    }

    pub fn reload_services(&mut self, cx: &mut Context<Root>) {
        let mut defs = self.store.load_services();
        defs.sort_by(|a, b| {
            a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.runner.sync_defs(defs.clone());
        self.update_mgr.sync_defs(defs.clone());
        self.defs = defs;
        self.overrides = self.store.load_overrides();
        self.runner.set_overrides(self.overrides.clone());
        self.ctx = None;
        self.proc_ctx = None;
        self.statuses = self.runner.statuses();
        // 自己写盘后的重载要把监听基线对齐，否则会被当成「外部改动」再触发一次。
        self.defs_watch.resync(&self.paths);
        cx.notify();
    }

    /// 外部文件变化触发的重载：与普通重载同一条路径（不动 `selected` 页面与抽屉，只刷新定义与状态）。
    pub fn reload_services_soft(&mut self, cx: &mut Context<Root>) {
        self.reload_services(cx);
    }

    pub fn logo_path(&self, id: &str, _def: &models::ServiceDef) -> Option<String> {
        let p = self.logo_svc.png_path(id);
        if p.is_file() {
            Some(p.to_string_lossy().to_string())
        } else {
            None
        }
    }

    pub fn cancel_settings(&mut self, cx: &mut Context<Root>) {
        if let Some(bk) = self.settings_backup.take() {
            self.settings = bk;
        }
        ail_core::i18n::set_lang(&self.settings.language);
        self.settings_draft = self.settings.clone();
        self.settings_open = false;
        self.settings_inputs_loaded = false;
        cx.notify();
    }

    pub fn save_settings_full(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        crate::settings_page::commit_and_close(self, window, cx);
    }

    // ---------------- 设置页后台测试 ----------------
    pub fn test_github_token(&mut self, cx: &mut Context<Root>) {
        let tok = uf::val_of(self, cx, "set:githubToken").trim().to_string();
        self.token_test = ("busy".into(), ail_core::i18n::tr("正在向 api.github.com/rate_limit 验证 Token…").into());
        let settings = self.settings_from_inputs(cx);
        let pass = if tok.is_empty() { settings.github_token.clone().unwrap_or_default() } else { tok };
        spawn_bg(cx, move || BgMsg::TokenDone(ai::check_github_token(&settings, &pass)));
        cx.notify();
    }

    pub fn fill_from_basalt(&mut self, cx: &mut Context<Root>) {
        self.basalt_busy = true;
        self.basalt_msg = None;
        let defs = self.defs.clone();
        let ovs = self.overrides.clone();
        let settings = self.settings.clone();
        spawn_bg(cx, move || BgMsg::BasaltDone(ai::basalt_ai_config(&settings, &defs, &ovs)));
        cx.notify();
    }

    pub fn fill_from_ollama(&mut self, cx: &mut Context<Root>) {
        self.basalt_busy = true;
        self.basalt_msg = None;
        let defs = self.defs.clone();
        let ovs = self.overrides.clone();
        let settings = self.settings.clone();
        spawn_bg(cx, move || BgMsg::BasaltDone(ai::ollama_ai_config(&settings, &defs, &ovs)));
        cx.notify();
    }

    pub fn list_ai_models(&mut self, cx: &mut Context<Root>) {
        let base = uf::val_of(self, cx, "set:aiBaseUrl");
        if base.trim().is_empty() {
            self.ai_models_msg = ("err".into(), ail_core::i18n::tr("请先填写接口地址。").into());
            cx.notify();
            return;
        }
        let key = uf::val_of(self, cx, "set:aiApiKey");
        let settings = self.settings_from_inputs(cx);
        self.ai_models_busy = true;
        self.ai_models_msg = ("busy".into(), ail_core::i18n::tr("正在请求 /models…").into());
        spawn_bg(cx, move || BgMsg::ModelsDone(ai::list_models(&settings, Some(&base), Some(&key))));
        cx.notify();
    }

    pub fn test_ai_connection(&mut self, cx: &mut Context<Root>) {
        let base = uf::val_of(self, cx, "set:aiBaseUrl");
        let key = uf::val_of(self, cx, "set:aiApiKey");
        let model = uf::val_of(self, cx, "set:aiModel");
        let settings = self.settings_from_inputs(cx);
        self.ai_test_busy = true;
        self.ai_test_msg = ("busy".into(), ail_core::i18n::tr("正在测试连接（会实际发送一次极小对话）…").into());
        spawn_bg(cx, move || BgMsg::TestDone(ai::test_connection(&settings, Some(&base), Some(&key), Some(&model))));
        cx.notify();
    }

    // ---------------- 图标 / 释放内存 ----------------
    pub fn reload_logo(&mut self, id: &str, url: &str, _w: &mut Window, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id == id).cloned() else { return };
        let mut ov_c = crate::drawer::find_ov(&self.overrides, id).cloned().unwrap_or_default();
        ov_c.logo_url = if url.trim().is_empty() { None } else { Some(url.trim().to_string()) };
        let mut ovs = self.overrides.clone();
        crate::drawer::put_ov(&mut ovs, id, ov_c.clone());
        self.overrides = ovs.clone();
        let _ = self.store.save_overrides(&ovs);
        self.runner.set_overrides(ovs);
        self.logo_svc.invalidate(id);
        let logo_svc = self.logo_svc.clone();
        let settings = self.settings.clone();
        self.toast(ail_core::i18n::tr("正在重新获取图标…"), ToastLevel::Info, cx);
        let id_s = id.to_string();
        spawn_bg(cx, move || {
            logo_svc.fetch_one(&def, Some(&ov_c), &settings, true);
            BgMsg::LogoReloaded { id: id_s }
        });
        cx.notify();
    }

    /// 首次启动本地没有模板时自动从 GitHub 拉取模板与图标；已有模板时不打扰。
    /// 每次启动都后台拉取最新模板与缺失图标；正在同步时不重复触发。
    pub fn start_template_sync_if_needed(&mut self, cx: &mut Context<Root>) {
        if self.syncing_templates {
            return;
        }
        self.start_template_sync(false, true, cx);
    }

    /// 从 GitHub 拉取/刷新模板与图标（后台线程，实时进度，完成后自动重载服务）。
    /// `silent=true` 用于启动静默检查：成功/失败只留状态，不弹 toast 打扰。
    pub fn start_template_sync(&mut self, force_icons: bool, silent: bool, cx: &mut Context<Root>) {
        if self.syncing_templates {
            return;
        }
        self.syncing_templates = true;
        self.template_sync_done = 0;
        self.template_sync_total = 0;
        self.template_sync_msg = ("busy".into(), ail_core::i18n::tr("正在从 GitHub 拉取模板与图标…").into());
        let paths = self.paths.clone();
        let settings = self.settings.clone();
        append_template_sync_log(&paths, &format!("start force_icons={force_icons} local_schemas={}", ail_core::schemas::load_schemas(&paths).len()));
        ail_core::applog::info(format!("template sync start force_icons={force_icons} local_schemas={}", ail_core::schemas::load_schemas(&paths).len()));
        let paths_bg = paths.clone();
        let (tx, rx) = std::sync::mpsc::channel::<BgMsg>();
        let spawn_res = std::thread::Builder::new().name("ail-template-sync".into()).spawn(move || {
            let started = Instant::now();
            append_template_sync_log(&paths_bg, "background task started");
            let tx_prog = tx.clone();
            let res = ail_core::templates::sync_from_github_with_progress(&paths_bg, &settings, force_icons, &|done, total, stage| {
                let _ = tx_prog.send(BgMsg::TemplateSyncProgress { text: stage.to_string(), done, total });
            });
            let line = match &res {
                Ok(s) => ail_core::tf!(
                    "OK {} templates, {} updated, {} icons, {} logo errors, {} template errors, {} ms",
                    s.templates,
                    s.updated,
                    s.logos_ok,
                    s.logo_errors.len(),
                    s.errors.len(),
                    started.elapsed().as_millis()
                ),
                Err(e) => ail_core::tf!("ERR {} ({} ms)", e, started.elapsed().as_millis()),
            };
            append_template_sync_log(&paths_bg, &line);
            ail_core::applog::info(format!("template sync finish: {line}"));
            let _ = tx.send(BgMsg::TemplatesSynced(res, silent));
        });
        if let Err(e) = spawn_res {
            self.syncing_templates = false;
            let msg = ail_core::tf!("启动模板同步线程失败：{e}");
            self.template_sync_msg = ("err".into(), msg.clone());
            if !silent {
                self.toast(msg, ToastLevel::Error, cx);
            }
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let mut final_reached = false;
            loop {
                match rx.try_recv() {
                    Ok(msg) => {
                        final_reached = matches!(msg, BgMsg::TemplatesSynced(..));
                        let _ = this.update(cx, |r, rcx| {
                            r.bg_queue.push(msg);
                            rcx.notify();
                        });
                        if final_reached { break; }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => { final_reached = true; break; }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
            if final_reached { break; }
        })
        .detach();
        cx.notify();
    }

    /// 重新读取 config/github-mirrors.json，并逐个测试镜像站连通性。
    pub fn test_github_mirrors(&mut self, cx: &mut Context<Root>) {
        let cfg = ail_core::mirror::load_config(&self.paths);
        self.settings.github_mirrors = cfg.clone();
        self.settings_draft.github_mirrors = cfg;
        self.mirror_test = ("busy".into(), ail_core::i18n::tr("正在测试镜像站…").into());
        let settings = self.settings.clone();
        spawn_bg(cx, move || BgMsg::MirrorTestDone(ail_core::mirror::test_mirrors(&settings)));
        cx.notify();
    }

    /// 仅重新加载镜像站配置（不测试）。
    pub fn reload_mirror_config(&mut self, cx: &mut Context<Root>) {
        let cfg = ail_core::mirror::load_config(&self.paths);
        self.settings.github_mirrors = cfg.clone();
        self.settings_draft.github_mirrors = cfg;
        cx.notify();
    }

    pub fn fetch_logos_batch(&mut self, cx: &mut Context<Root>) {
        let defs: Vec<models::ServiceDef> = self.defs.clone();
        let logo_svc = self.logo_svc.clone();
        let settings = self.settings.clone();
        let ovs = self.overrides.clone();
        spawn_bg(cx, move || {
            let mut loaded = 0usize;
            for d in &defs {
                let ov = crate::drawer::find_ov(&ovs, &d.id);
                let before = logo_svc.get(&d.id).and_then(|i| i.data_url);
                let info = logo_svc.fetch_one(d, ov, &settings, false);
                if before.is_none() && info.data_url.is_some() {
                    loaded += 1;
                }
            }
            BgMsg::LogosBatchDone { loaded }
        });
    }

    pub fn start_release(&mut self, kill_non_critical: bool, cx: &mut Context<Root>) {
        if let Some(Modal::Release(st)) = self.modal.as_mut() {
            if st.busy { return; }
            st.busy = true;
            st.confirm_full = false;
        }
        let runner = self.runner.clone();
        let keep = self.settings.memory_keep_processes.clone();
        spawn_bg(cx, move || BgMsg::ReleaseDone(memrel::run_with_whitelist(&runner, kill_non_critical, &keep)));
        cx.notify();
    }

    pub fn open_release(&mut self, cx: &mut Context<Root>) {
        self.modal = Some(Modal::Release(ReleaseModalState::default()));
        cx.notify();
    }

    // ---------------- 采样历史 ----------------
    pub fn open_history(&mut self, cx: &mut Context<Root>) {
        let st = HistoryModalState::load(&self.history_store, ail_core::history::today());
        self.modal = Some(Modal::History(st));
        cx.notify();
    }

    // ---------------- 配置 JSON 弹窗 ----------------
    pub fn open_config_modal(&mut self, sid: &str, ckey: &str, w: &mut Window, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id == sid).cloned() else { return };
        let ov = crate::drawer::find_ov(&self.overrides, sid);
        let cfs = svcgen::merged_config_files(&def, ov);
        let target_key = if cfs.iter().any(|c| c.key == ckey) {
            ckey.to_string()
        } else {
            cfs.first().map(|c| c.key.clone()).unwrap_or_default()
        };
        let raw = cfs.iter().find(|c| c.key == target_key).map(read_config_file_text).unwrap_or_default();
        let schema = cfs.iter().find(|c| c.key == target_key).and_then(crate::config_form::load_schema);
        let cleaned = ail_core::config::sanitize_json(&raw);
        let (data, parse_error) = match serde_json::from_str::<serde_json::Value>(&cleaned) {
            Ok(v @ serde_json::Value::Object(_)) => (v, None),
            Ok(_) => (serde_json::Value::Object(Default::default()), Some(ail_core::i18n::tr("JSON 根节点必须是对象（{ … }）").to_string())),
            Err(e) => (serde_json::Value::Object(Default::default()), Some(ail_core::tf!("JSON 语法错误：{e}"))),
        };
        let tab = if schema.is_some() && parse_error.is_none() { crate::modals::ConfigView::Form } else { crate::modals::ConfigView::Source };
        uf::drop_prefix(self, "cfg:");
        uf::area_ent(self, "cfg:text", w, cx, &raw, "{\n  \n}");
        uf::set_area(self, "cfg:text", &raw, w, cx);
        self.modal = Some(Modal::Config(crate::modals::ConfigModalState {
            svc_id: sid.to_string(),
            key: target_key,
            busy: false,
            status: None,
            schema,
            data,
            tab,
            show_all_model: false,
            show_all_server: false,
            dirty: false,
            confirm_delete: false,
            parse_error,
        }));
        cx.notify();
    }

    pub fn switch_config_tab(&mut self, sid: &str, ckey: &str, w: &mut Window, cx: &mut Context<Root>) {
        self.open_config_modal(sid, ckey, w, cx);
    }

    /// 表单文本输入框 → 弹窗里的 JSON 数据。
    pub fn sync_config_form_to_data(&mut self, cx: &mut Context<Root>) {
        let Some(Modal::Config(st)) = self.modal.as_ref() else { return };
        let schema = st.schema.clone();
        let mut data = st.data.clone();
        let changed = crate::config_form::sync_form_inputs(&self.inputs, cx, schema.as_ref(), &mut data);
        if changed {
            if let Some(Modal::Config(s)) = self.modal.as_mut() {
                s.data = data;
                s.dirty = true;
            }
        }
    }

    /// 表单 ↔ 源码切换。切到源码前先把已编辑的表单值同步进 JSON；切回表单前重新校验源码 JSON。
    pub fn switch_config_view(&mut self, to: crate::modals::ConfigView, w: &mut Window, cx: &mut Context<Root>) {
        use crate::modals::ConfigView;
        let Some(Modal::Config(st)) = self.modal.as_ref() else { return };
        if st.tab == to {
            return;
        }
        if to == ConfigView::Source {
            self.sync_config_form_to_data(cx);
            let raw = match self.modal.as_ref() {
                Some(Modal::Config(s)) => serde_json::to_string_pretty(&s.data)
                    .map(|mut t| {
                        if !t.ends_with('\n') {
                            t.push('\n');
                        }
                        t
                    })
                    .unwrap_or_else(|_| "{}".into()),
                _ => return,
            };
            uf::set_area(self, "cfg:text", &raw, w, cx);
            if let Some(Modal::Config(s)) = self.modal.as_mut() {
                s.tab = ConfigView::Source;
                s.status = None;
                s.confirm_delete = false;
            }
        } else {
            let raw = uf::area_val(self, cx, "cfg:text");
            let cleaned = ail_core::config::sanitize_json(&raw);
            match serde_json::from_str::<serde_json::Value>(&cleaned) {
                Ok(v @ serde_json::Value::Object(_)) => {
                    uf::drop_prefix(self, "cfg:f:");
                    if let Some(Modal::Config(s)) = self.modal.as_mut() {
                        s.data = v;
                        s.parse_error = None;
                        s.tab = ConfigView::Form;
                        s.status = None;
                        s.confirm_delete = false;
                        s.dirty = true;
                    }
                }
                Ok(_) => {
                    if let Some(Modal::Config(s)) = self.modal.as_mut() {
                        s.status = Some(("err".into(), ail_core::i18n::tr("JSON 根节点必须是对象（{ … }），无法切回表单").into()));
                    }
                    self.toast(ail_core::i18n::tr("JSON 根节点必须是对象（{ … }）"), ToastLevel::Error, cx);
                }
                Err(e) => {
                    if let Some(Modal::Config(s)) = self.modal.as_mut() {
                        s.status = Some(("err".into(), ail_core::tf!("JSON 语法错误：{e}")));
                    }
                    self.toast(ail_core::tf!("JSON 语法错误：{e}"), ToastLevel::Error, cx);
                }
            }
        }
        cx.notify();
    }

    /// 表单模式保存：先把输入框同步进 JSON，再按原有校验/备份流程落盘。
    pub fn save_config_form(&mut self, cx: &mut Context<Root>) {
        self.sync_config_form_to_data(cx);
        let raw = match self.modal.as_ref() {
            Some(Modal::Config(st)) => serde_json::to_string_pretty(&st.data)
                .map(|mut t| {
                    if !t.ends_with('\n') {
                        t.push('\n');
                    }
                    t
                })
                .unwrap_or_else(|_| "{}".into()),
            _ => return,
        };
        self.save_config_now(raw, cx);
    }

    pub fn save_config_now(&mut self, raw: String, cx: &mut Context<Root>) {
        let Some(Modal::Config(st)) = self.modal.clone() else { return };
        if st.busy { return; }
        let Some(def) = self.defs.iter().find(|d| d.id == st.svc_id).cloned() else { return };
        let ov = crate::drawer::find_ov(&self.overrides, &st.svc_id);
        let cfs = svcgen::merged_config_files(&def, ov);
        let Some(cf) = cfs.iter().find(|c| c.key == st.key).cloned() else { return };

        let cleaned = ail_core::config::sanitize_json(&raw);
        match serde_json::from_str::<serde_json::Value>(&cleaned) {
            Ok(serde_json::Value::Object(_)) => {}
            Ok(_) => {
                if let Some(Modal::Config(s)) = self.modal.as_mut() {
                    s.status = Some(("err".into(), ail_core::i18n::tr("JSON 根节点必须是对象（{ … }）").into()));
                }
                self.toast(ail_core::i18n::tr("配置根节点必须是 JSON 对象"), ToastLevel::Error, cx);
                return;
            }
            Err(e) => {
                if let Some(Modal::Config(s)) = self.modal.as_mut() {
                    s.status = Some(("err".into(), ail_core::tf!("JSON 语法错误：{e}")));
                }
                self.toast(ail_core::tf!("JSON 语法错误：{e}"), ToastLevel::Error, cx);
                return;
            }
        }
        if let Some(Modal::Config(s)) = self.modal.as_mut() {
            s.busy = true;
            s.status = Some(("busy".into(), ail_core::i18n::tr("正在校验并保存…").into()));
        }
        spawn_bg(cx, move || {
            let (ok, msg) = write_config_checked(&cf, &cleaned);
            BgMsg::CfgSaved { key: st.key, ok, msg }
        });
        cx.notify();
    }

    pub fn create_config_now(&mut self, key: String, label: String, copy_from: String, cx: &mut Context<Root>) {
        let sid = match self.modal.clone() {
            Some(Modal::NewConfig(st)) => st.svc_id,
            _ => return,
        };
        let key = key.trim().to_string();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
            self.toast(ail_core::i18n::tr("名称只能包含字母、数字、-、_、."), ToastLevel::Error, cx);
            return;
        }
        let Some(def) = self.defs.iter().find(|d| d.id == sid).cloned() else { return };
        let mut ov = crate::drawer::find_ov(&self.overrides, &sid).cloned().unwrap_or_default();
        let existing_cfs = svcgen::merged_config_files(&def, Some(&ov));
        if existing_cfs.iter().any(|c| c.key.eq_ignore_ascii_case(&key)) {
            self.toast(ail_core::tf!("配置名称已存在：{key}，请换一个名称"), ToastLevel::Error, cx);
            return;
        }
        let template = existing_cfs.first().cloned();
        let (base_dir, tpl_schema, tpl_schema_model, tpl_validate) = if let Some(t) = template.clone() {
            let p = PathBuf::from(command::expand_env_vars(&t.path));
            let dir = p.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| self.paths.data_dir());
            (dir, t.schema.clone(), t.schema_model.clone(), t.validate.clone())
        } else {
            // 模板没有预置配置文件时，以服务工作目录（或数据目录）为默认位置，创建用户配置文件。
            let dir = def
                .cwd
                .as_deref()
                .map(command::expand_env_vars)
                .map(PathBuf::from)
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or_else(|| self.paths.data_dir());
            (dir, None, None, None)
        };
        let new_path = base_dir.join(format!("{key}.json"));
        if new_path.exists() {
            self.toast(ail_core::tf!("文件已存在：{}", new_path.display()), ToastLevel::Error, cx);
            return;
        }
        let body = if copy_from.trim().is_empty() {
            "{}\n".to_string()
        } else {
            existing_cfs
                .iter()
                .find(|c| c.key == copy_from)
                .map(read_config_file_text)
                .unwrap_or_else(|| "{}\n".into())
        };
        if let Some(parent) = new_path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                self.toast(ail_core::tf!("创建配置目录失败：{e}"), ToastLevel::Error, cx);
                return;
            }
        }
        if let Err(e) = std::fs::write(&new_path, body) {
            self.toast(ail_core::tf!("创建配置文件失败：{e}"), ToastLevel::Error, cx);
            return;
        }
        let desc = if copy_from.trim().is_empty() {
            ail_core::i18n::tr("用户新增的配置").to_string()
        } else {
            ail_core::tf!("用户新增的配置（复制自 {copy_from}）")
        };
        let label = if label.trim().is_empty() { key.clone() } else { label.trim().to_string() };
        ov.extra_config_files.get_or_insert_with(Vec::new).push(models::ConfigFileSpec {
            key: key.clone(),
            label,
            path: ail_core::command::normalize_win_path(&new_path.to_string_lossy()),
            schema: tpl_schema,
            schema_model: tpl_schema_model,
            desc: Some(desc),
            validate: tpl_validate,
        });
        // 若该名称之前被删除（模板预置或用户配置），重新新增时必须取消删除标记，否则会被合并逻辑过滤掉。
        ov.deleted_config_files.retain(|k| !k.eq_ignore_ascii_case(&key));
        let mut ovs = self.overrides.clone();
        crate::drawer::put_ov(&mut ovs, &sid, ov);
        if let Err(e) = self.store.save_overrides(&ovs) {
            let _ = std::fs::remove_file(&new_path);
            self.toast(ail_core::tf!("保存配置覆盖失败：{e}"), ToastLevel::Error, cx);
            return;
        }
        self.overrides = ovs.clone();
        self.runner.set_overrides(ovs);
        self.close_modal(cx);
        self.toast(ail_core::tf!("已新增配置 {key}"), ToastLevel::Ok, cx);
        cx.notify();
    }

    pub fn delete_config_item(&mut self, sid: &str, key: &str, _w: &mut Window, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id.eq_ignore_ascii_case(sid)).cloned() else {
            self.toast(ail_core::i18n::tr("找不到这个服务"), ToastLevel::Error, cx);
            return;
        };
        let mut ovs = self.overrides.clone();
        let mut ov = crate::drawer::find_ov(&ovs, sid).cloned().unwrap_or_default();
        let removed_cf = svcgen::merged_config_files(&def, Some(&ov))
            .into_iter()
            .find(|c| c.key.eq_ignore_ascii_case(key));
        if removed_cf.is_none() {
            self.toast(ail_core::tf!("未找到配置文件 {key}"), ToastLevel::Error, cx);
            return;
        }
        let key_eq = |c: &models::ConfigFileSpec| c.key.eq_ignore_ascii_case(key);
        let in_extra = ov.extra_config_files.as_ref().map(|l| l.iter().any(key_eq)).unwrap_or(false);
        if in_extra {
            ov.extra_config_files = ov
                .extra_config_files
                .take()
                .map(|l| l.into_iter().filter(|c| !key_eq(c)).collect());
            ov.deleted_config_files.retain(|k| !k.eq_ignore_ascii_case(key));
        } else {
            // 模板预置配置也允许删除：记入实例级删除列表，不改模板、不影响其它实例。
            if !ov.deleted_config_files.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                ov.deleted_config_files.push(key.to_string());
            }
        }
        crate::drawer::put_ov(&mut ovs, sid, ov.clone());
        // 先落盘成功再更新内存状态，避免写盘失败后界面已经认为配置被删除。
        if let Err(e) = self.store.save_overrides(&ovs) {
            self.toast(ail_core::tf!("保存删除记录失败：{e}"), ToastLevel::Error, cx);
            return;
        }
        self.overrides = ovs.clone();
        self.runner.set_overrides(ovs);

        if let Some(rcf) = removed_cf {
            let p = PathBuf::from(command::expand_env_vars(&rcf.path));
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
                let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_file(parent.join(format!("{stem}.bak.json")));
                }
            }
        }
        if matches!(self.modal.as_ref(), Some(Modal::Config(st)) if st.key.eq_ignore_ascii_case(key)) {
            self.close_modal(cx);
        }
        self.reload_services(cx);
        self.toast(ail_core::tf!("已删除配置 {key}"), ToastLevel::Ok, cx);
        cx.notify();
    }

    // ---------------- 抽屉保存 & AI 调参 ----------------
    pub fn save_drawer(&mut self, id: &str, _w: &mut Window, cx: &mut Context<Root>) {
        let Some(def) = self.defs.iter().find(|d| d.id == id).cloned() else { return };
        // 用户实例配置（可执行文件 / 工作目录 / 网页地址）写入 config/services/<id>.json，与模板（Schema）分离。
        let exe_v = uf::val_of(self, cx, crate::drawer::DW_EXE);
        let cwd_v = uf::val_of(self, cx, crate::drawer::DW_CWD);
        // 网页地址改为只读展示：支持 Web 的服务由地址/端口字段自动计算，不再把输入框里的值写回实例。
        let web_v = if def.web_access.is_some() { String::new() } else { def.web.clone().unwrap_or_default() };
        if let Err(e) = ail_core::schemas::save_instance_runtime_settings(id, &exe_v, &cwd_v, &web_v, &self.paths) {
            self.toast(ail_core::tf!("保存实例配置失败：{e}"), ToastLevel::Error, cx);
            return;
        }
        let mut ovs = self.overrides.clone();
        let mut ov = crate::drawer::find_ov(&ovs, id).cloned().unwrap_or_default();
        // 主题色与图标只由模板（自定义模板在「编辑模板」里维护）决定；
        // 实例参数抽屉不再改写 overrides 里的 accent / logoUrl。
        ov.extra_args = crate::parse_lines(&uf::area_val(self, cx, crate::drawer::DW_EXTRA_ARGS));
        ov.extra_env = crate::parse_env_lines(&uf::area_val(self, cx, crate::drawer::DW_EXTRA_ENV));

        for f in &def.fields {
            let key = crate::drawer::dw_field_key(&f.key);
            if self.inputs.contains_key(&key) {
                ov.fields.insert(f.key.clone(), Some(uf::val_of(self, cx, &key)));
            }
        }
        crate::drawer::put_ov(&mut ovs, id, ov.clone());
        if let Err(e) = self.store.save_overrides(&ovs) {
            self.toast(ail_core::tf!("保存失败：{e}"), ToastLevel::Error, cx);
            return;
        }
        self.overrides = ovs.clone();
        self.runner.set_overrides(ovs);
        if let Err(e) = ail_core::web::apply_config(&def, Some(&ov)) {
            self.toast(ail_core::tf!("参数已保存，但 Web 地址/端口同步到配置文件失败：{e}"), ToastLevel::Error, cx);
        }
        self.reload_services(cx);
        if let Some(st) = self.drawer.as_mut() {
            st.save_status = Some((true, ail_core::i18n::tr("已保存到当前服务实例（config/services）、overrides.json，重启该服务后新参数生效。").into()));
        }
        self.toast(ail_core::i18n::tr("已保存参数"), ToastLevel::Ok, cx);
        cx.notify();
    }

    pub fn run_drawer_ai(&mut self, id: &str, cx: &mut Context<Root>) {
        if !ai::is_configured(&self.settings) {
            if let Some(st) = self.drawer.as_mut() {
                st.ai.need_setup = true;
            }
            cx.notify();
            return;
        }
        let Some(def) = self.defs.iter().find(|d| d.id == id).cloned() else { return };
        let mut values = BTreeMap::new();
        for f in &def.fields {
            let k = crate::drawer::dw_field_key(&f.key);
            if self.inputs.contains_key(&k) {
                values.insert(f.key.clone(), uf::val_of(self, cx, &k));
            }
        }
        let extra_args = crate::parse_lines(&uf::area_val(self, cx, crate::drawer::DW_EXTRA_ARGS));
        let extra_env = crate::parse_env_lines(&uf::area_val(self, cx, crate::drawer::DW_EXTRA_ENV));
        let notes_in = uf::val_of(self, cx, crate::drawer::DW_AI_NOTES).trim().to_string();
        let notes = if notes_in.is_empty() { def.notes.clone() } else { Some(notes_in) };
        let repo_hint = def.update.as_ref().and_then(|u| u.repo.clone());
        let settings = self.settings.clone();
        if let Some(st) = self.drawer.as_mut() {
            st.ai.busy = true;
            st.ai.error.clear();
            st.ai.need_setup = false;
        }
        let id_s = id.to_string();
        spawn_bg(cx, move || {
            let ctx = ai::AiPromptContext {
                mode: "drawer".into(),
                current: Some(def),
                values: Some(values),
                extra_args: Some(extra_args),
                extra_env: Some(extra_env),
            };
            let resp = ai::analyze(&settings, svcgen::ServiceProbeResult::default(), Vec::new(), notes, repo_hint, ctx);
            BgMsg::AiSvcDone { seq: u64::MAX, mode: "drawer".into(), id: Some(id_s), resp }
        });
        cx.notify();
    }

    fn apply_drawer_ai(&mut self, id: &str, resp: ai::AiAnalyzeResponse, window: &mut Window, cx: &mut Context<Root>) {
        let open_same = self.drawer.as_ref().map(|d| d.svc_id == id).unwrap_or(false);
        if !open_same { return; }
        if let Some(st) = self.drawer.as_mut() {
            st.ai.busy = false;
            if !resp.ok {
                if resp.code.as_deref() == Some("ai_not_configured") {
                    st.ai.need_setup = true;
                } else {
                    st.ai.error = resp.message.clone().unwrap_or_else(|| ail_core::i18n::tr("AI 分析失败").into());
                }
                cx.notify();
                return;
            }
        }
        let def_fields: HashSet<String> = self.defs.iter()
            .find(|d| d.id == id)
            .map(|d| d.fields.iter().map(|f| f.key.clone()).collect())
            .unwrap_or_default();
        let mut changed = 0usize;
        if let Some(vals) = resp.values {
            for (k, v) in vals {
                if def_fields.contains(&k) {
                    let ikey = crate::drawer::dw_field_key(&k);
                    if self.inputs.contains_key(&ikey) {
                        let old = uf::val_of(self, cx, &ikey);
                        if old != v {
                            uf::set_input(self, &ikey, &v, window, cx);
                            changed += 1;
                        }
                    }
                }
            }
        }
        if let Some(ea) = resp.extra_args {
            let cur = uf::area_val(self, cx, crate::drawer::DW_EXTRA_ARGS);
            let next = ea.join("\n");
            if !next.is_empty() && next != cur {
                uf::set_area(self, crate::drawer::DW_EXTRA_ARGS, &next, window, cx);
            }
        }
        if let Some(ee) = resp.extra_env {
            let cur = uf::area_val(self, cx, crate::drawer::DW_EXTRA_ENV);
            let lines: Vec<String> = ee.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let next = lines.join("\n");
            if !next.is_empty() && next != cur {
                uf::set_area(self, crate::drawer::DW_EXTRA_ENV, &next, window, cx);
            }
        }
        let mut summary = resp.summary.or(resp.message).unwrap_or_default();
        if !resp.warnings.is_empty() {
            summary.push_str(&ail_core::tf!("\n提示：{}", resp.warnings.join("；")));
        }
        if let Some(st) = self.drawer.as_mut() {
            st.ai.summary = summary;
            st.ai.changed = changed;
        }
        if changed > 0 {
            self.toast(ail_core::tf!("AI 已填入 {changed} 项建议，检查后点保存"), ToastLevel::Ok, cx);
        } else {
            self.toast(ail_core::i18n::tr("AI 分析完成，未发现需要修改的参数"), ToastLevel::Ok, cx);
        }
        cx.notify();
    }

    // ---------------- drain_bg（Render 顶部调用） ----------------
    pub fn drain_bg(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let msgs: Vec<BgMsg> = std::mem::take(&mut self.bg_queue);
        for m in msgs {
            match m {
                BgMsg::TokenDone(res) => {
                    self.token_test = (
                        if res.ok { "ok".into() } else { "err".into() },
                        format_token_result(&res),
                    );
                }
                BgMsg::BasaltDone(res) => {
                    self.basalt_busy = false;
                    if res.ok {
                        uf::set_input(self, "set:aiBaseUrl", &res.base_url, window, cx);
                        uf::set_input(self, "set:aiApiKey", &res.api_key, window, cx);
                        if !res.model.is_empty() {
                            uf::set_input(self, "set:aiModel", &res.model, window, cx);
                        }
                        self.basalt_msg = Some((true, ail_core::tf!("已填入（来源：{} · 模型 {}）", res.source, if res.model.is_empty() { "—".into() } else { res.model })));
                    } else {
                        self.basalt_msg = Some((false, res.error.unwrap_or_else(|| ail_core::i18n::tr("未读取到 Basalt AI 配置").into())));
                    }
                }
                BgMsg::ModelsDone(res) => {
                    self.ai_models_busy = false;
                    if res.ok {
                        self.ai_models = res.models;
                        self.ai_models_msg = ("ok".into(), ail_core::tf!("获取到 {} 个模型，点击标签即可填入：", self.ai_models.len()));
                        let first_id = self.ai_models.first().map(|m| m.id.clone());
                        if let Some(fid) = first_id {
                            let cur = uf::val_of(self, cx, "set:aiModel");
                            if cur.trim().is_empty() {
                                uf::set_input(self, "set:aiModel", &fid, window, cx);
                            }
                        }
                    } else {
                        self.ai_models = Vec::new();
                        self.ai_models_msg = ("err".into(), res.message.unwrap_or_else(|| ail_core::i18n::tr("获取模型列表失败").into()));
                    }
                }
                BgMsg::TestDone(res) => {
                    self.ai_test_busy = false;
                    let msg = ail_core::tf!(
                        "{}（耗时 {} ms）",
                        res.message.unwrap_or_else(|| if res.ok { ail_core::i18n::tr("连接成功").into() } else { ail_core::i18n::tr("连接失败").into() }),
                        res.latency_ms
                    );
                    self.ai_test_msg = (if res.ok { "ok".into() } else { "err".into() }, msg);
                    if !res.models.is_empty() {
                        self.ai_models = res.models;
                    }
                }
                BgMsg::ProbeDone { seq, path, res } => crate::svc_modal::on_probe_done(self, seq, &path, res, window, cx),
                BgMsg::LookupDone { seq, res } => crate::svc_modal::on_lookup_done(self, seq, res, window, cx),
                BgMsg::AiSvcDone { seq, mode, id, resp } => {
                    if mode == "drawer" {
                        self.apply_drawer_ai(&id.unwrap_or_default(), resp, window, cx);
                    } else {
                        crate::svc_modal::on_ai_done(self, seq, &mode, resp, window, cx);
                    }
                }
                BgMsg::ReleaseDone(res) => {
                    if let Some(Modal::Release(st)) = self.modal.as_mut() {
                        st.busy = false;
                        st.result = Some(res.clone());
                    }
                    self.toast(ail_core::tf!("已释放 {} 内存", crate::fmt_bytes(res.freed.max(0) as u64)), ToastLevel::Ok, cx);                }
                BgMsg::LogoReloaded { id: _ } => {
                    self.toast(ail_core::i18n::tr("图标已更新"), ToastLevel::Ok, cx);
                }
                BgMsg::LogosBatchDone { loaded: _ } => {}
                BgMsg::MirrorTestDone((ok, text)) => {
                    if text.trim().is_empty() {
                        self.mirror_test = ("err".into(), ail_core::i18n::tr("镜像测试没有返回结果").into());
                    } else {
                        self.mirror_test = (if ok { "ok".into() } else { "err".into() }, text);
                    }
                }
                BgMsg::TemplateSyncProgress { text, done, total } => {
                    self.template_sync_done = done;
                    self.template_sync_total = total;
                    let label = if total > 0 {
                        ail_core::tf!("{}（{}/{}）", text, done, total)
                    } else {
                        text
                    };
                    self.template_sync_msg = ("busy".into(), label);
                }
                BgMsg::TemplatesSynced(res, silent) => {
                    self.syncing_templates = false;
                    self.template_sync_done = 0;
                    self.template_sync_total = 0;
                    match res {
                        Ok(sum) => {
                            self.template_sync_msg = ("ok".into(), sum.describe());
                            self.pick_fresh = true;
                            self.reload_services(cx);
                            self.fetch_logos_batch(cx);
                            // 启动静默检查只更新状态；手动刷新才弹 toast。
                            if !silent {
                                self.toast(sum.describe(), ToastLevel::Ok, cx);
                            }
                        }
                        Err(e) => {
                            let msg = ail_core::tf!("拉取模板失败：{}", e);
                            self.template_sync_msg = ("err".into(), msg.clone());
                            if !silent {
                                self.toast(msg, ToastLevel::Error, cx);
                            }
                        }
                    }
                }
                BgMsg::CfgSaved { key, ok, msg } => {
                    if let Some(Modal::Config(st)) = self.modal.as_mut() {
                        st.busy = false;
                        if ok {
                            st.dirty = false;
                        }
                        st.status = Some((if ok { "ok".into() } else { "err".into() }, msg.clone()));
                    }
                    if ok {
                        self.toast(ail_core::tf!("已保存配置 {key}"), ToastLevel::Ok, cx);
                    } else {
                        self.toast(msg, ToastLevel::Error, cx);
                    }
                }
                BgMsg::Picked { key, path, probe } => {
                    if let Some(p) = path {
                        let p2 = p.clone();
                        uf::set_input(self, &key, &p, window, cx);
                        if probe {
                            self.start_ns_probe(&p2, window, cx);
                        }
                    }
                }
                BgMsg::DeployDone { id, ok, msg: _msg } => {
                    self.deploying = None;
                    if ok {
                        self.reload_services(cx);
                        self.select(&id);
                    }
                    // 结果与命令详情已经在独立下载窗口中展示。
                }
                BgMsg::SvcActionDone { id: _id, action, ok, msg } => {
                    if ok {
                        ail_core::applog::info(format!("service {_id} {action} ok: {msg}"));
                    } else {
                        ail_core::applog::error(format!("service {_id} {action} failed: {msg}"));
                    }
                    if !ok {
                        let label = match action.as_str() { "start" => ail_core::i18n::tr("启动"), "stop" => ail_core::i18n::tr("停止"), _ => ail_core::i18n::tr("重启") };
                        self.toast(ail_core::tf!("{label}失败：{msg}"), ToastLevel::Error, cx);
                    }
                }
                BgMsg::SelfUpdateDone(res) => {
                    if let Some(Modal::SelfUpdate(st)) = self.modal.as_mut() {
                        st.checking = false;
                        st.installing = false;
                        st.install_done = false;
                        st.install_msg.clear();
                        st.install_error = None;
                        match res {
                            Ok(info) => {
                                st.info = Some(info);
                                st.error = None;
                            }
                            Err(e) => {
                                st.info = None;
                                st.error = Some(e);
                            }
                        }
                    }
                }
                BgMsg::SelfUpdateAutoDone(res) => {
                    if self.settings.auto_check_self_update {
                        if let Ok(info) = res {
                            // 同一个版本只弹一次：自动检查可能重跑，用户关掉后不该再被拦一次。
                            let already = self
                                .self_update_notified
                                .as_deref()
                                .map(|v| v == info.latest)
                                .unwrap_or(false);
                            if info.has_update && !already {
                                self.self_update_notified = Some(info.latest.clone());
                                if self.modal.is_none() && !self.settings_open {
                                    self.modal = Some(Modal::SelfUpdate(crate::modals::SelfUpdateModalState {
                                        checking: false,
                                        info: Some(info),
                                        ..Default::default()
                                    }));
                                } else {
                                    self.pending_self_update = Some(info);
                                }
                            }
                        }
                    }
                    // 启动自动检查失败不打扰用户（可在关于页手动检查）。
                }
                BgMsg::SelfUpdateInstallDone(res) => {
                    self.self_update_running = false;
                    match res {
                        Ok(done) => {
                            self.pending_self_update = None;
                            match spawn_restart_after_update(&done.exe_path) {
                                Ok(()) => {
                                    cx.spawn(async move |this, cx| {
                                        cx.background_executor().timer(Duration::from_millis(900)).await;
                                        this.update(cx, |r, rcx| r.request_exit(rcx)).ok();
                                    })
                                    .detach();
                                }
                                Err(e) => {
                                    self.toast(
                                        ail_core::tf!("程序已替换为新版本，但自动重启失败：{e}。请手动重新打开 AILancher。"),
                                        ToastLevel::Error,
                                        cx,
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            // 失败详情保留在独立下载窗口中；同时重新打开检查更新弹窗，提示用户手动下载。
                            let info = self.pending_self_update.take();
                            self.modal = Some(Modal::SelfUpdate(crate::modals::SelfUpdateModalState {
                                checking: false,
                                info,
                                install_error: Some(e),
                                ..Default::default()
                            }));
                        }
                    }
                }
                BgMsg::SvcSaved { ok, id, message, warnings } => {
                    self.reload_services(cx);
                    let suffix = if warnings.is_empty() { String::new() } else { ail_core::tf!("（{} 条提示：{}）", warnings.len(), warnings[0]) };
                    if ok {
                        if let Some(id) = id {
                            self.close_modal(cx);
                            // 模板保存返回的是模板 ID，不一定存在同名服务实例；存在时才切换选中。
                            if self.defs.iter().any(|d| d.id == id) {
                                self.select(&id);
                            }
                            self.toast(format!("{message}{suffix}"), ToastLevel::Ok, cx);
                        }
                    } else {
                        if let Some(Modal::Svc(st)) = self.modal.as_mut() {
                            st.form_error = Some(format!("{message}{suffix}"));
                            st.busy = false;
                        }
                        self.toast(format!("{message}{suffix}"), ToastLevel::Error, cx);
                    }
                }
            }
        }
        cx.notify();
    }
}

pub fn read_config_file_text(cf: &models::ConfigFileSpec) -> String {
    let p = PathBuf::from(command::expand_env_vars(&cf.path));
    match std::fs::read_to_string(&p) {
        // 读取失败时返回纯注释文本（不能附带 `{}`），避免表单把空对象当成合法配置而覆盖原文件。
        Ok(s) => s,
        Err(e) => ail_core::tf!("// 读取文件失败：{e}\n"),
    }
}

/// 写 `<stem>.tmp.json` → 可选 validate 命令（替换 `{file}`，超时 20s 强杀）→ 备份 `.bak.json` → 替换正式文件。
pub fn write_config_checked(cf: &models::ConfigFileSpec, cleaned: &str) -> (bool, String) {
    let raw_norm = match serde_json::from_str::<serde_json::Value>(cleaned) {
        Ok(v @ serde_json::Value::Object(_)) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| cleaned.to_string()),
        _ => return (false, ail_core::i18n::tr("根节点必须是 JSON 对象").into()),
    };
    let target = PathBuf::from(command::expand_env_vars(&cf.path));
    let parent = target.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    if let Err(e) = std::fs::create_dir_all(&parent) {
        return (false, ail_core::tf!("无法创建目录：{e}"));
    }
    let stem = target.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "config".into());
    let tmp = parent.join(format!("{stem}.tmp.json"));
    if let Err(e) = std::fs::write(&tmp, raw_norm.as_bytes()) {
        return (false, ail_core::tf!("写入临时文件失败：{e}"));
    }

    if let Some(cmds) = &cf.validate {
        for cmd_t in cmds {
            if cmd_t.trim().is_empty() { continue; }
            let cmd_s = cmd_t.replace("{file}", &tmp.to_string_lossy()).replace("{target}", &target.to_string_lossy());
            match run_shell_checked(&cmd_s, parent.as_path(), Duration::from_secs(20)) {
                Ok((code, out)) if code == 0 => {
                    let _ = out;
                }
                Ok((code, out)) => {
                    let _ = std::fs::remove_file(&tmp);
                    let snippet: String = out.chars().take(800).collect();
                    return (false, ail_core::tf!("配置校验未通过（退出码 {code}）：\n{snippet}"));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return (false, ail_core::tf!("执行校验命令失败：{e}"));
                }
            }
        }
    }

    let bak = parent.join(format!("{stem}.bak.json"));
    let had_target = target.exists();
    if had_target {
        if let Err(e) = std::fs::copy(&target, &bak) {
            let _ = std::fs::remove_file(&tmp);
            return (false, ail_core::tf!("备份 .bak 失败，未覆盖原文件：{e}"));
        }
    }
    if had_target {
        if let Err(e) = std::fs::remove_file(&target) {
            let _ = std::fs::remove_file(&tmp);
            return (false, ail_core::tf!("替换原文件失败：{e}"));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        if had_target && bak.exists() {
            let _ = std::fs::copy(&bak, &target);
        }
        let _ = std::fs::remove_file(&tmp);
        return (false, ail_core::tf!("写入正式文件失败（{}）：{e}", if had_target { ail_core::i18n::tr("已尝试回滚") } else { ail_core::i18n::tr("原文件未改动") }));
    }
    (true, ail_core::tf!("已保存 {}", target.display()))
}

fn run_shell_checked(cmd_s: &str, cwd: &Path, timeout: Duration) -> Result<(i32, String), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let mut command = Command::new("cmd.exe");
    command
        .args(["/d", "/s", "/c"])
        // cmd /s /c 的规则：整条命令再加一层外层引号，内层路径引号才会原样保留。
        .raw_arg(format!("\"{cmd_s}\""))
        .current_dir(cwd)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    // 必须并发读取 stdout/stderr，否则校验命令输出较多时会塞满管道导致死锁直到超时。
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let mut out_reader = out_pipe.map(|mut p| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = p.read_to_end(&mut b);
            b
        })
    });
    let mut err_reader = err_pipe.map(|mut p| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = p.read_to_end(&mut b);
            b
        })
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut out = String::new();
                if let Some(t) = out_reader.take() {
                    if let Ok(b) = t.join() {
                        out.push_str(&ail_core::runner::decode_console_bytes(&b));
                    }
                }
                if let Some(t) = err_reader.take() {
                    if let Ok(b) = t.join() {
                        out.push_str(&ail_core::runner::decode_console_bytes(&b));
                    }
                }
                return Ok((st.code().unwrap_or(-1), out));
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ail_core::tf!("校验超时（{} 秒）已强制结束", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ail_core::models::ConfigFileSpec;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "ail-app-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn timestamp_helpers_return_valid_shapes() {
        let ymd = local_ymd(1_700_000_000_000);
        assert_eq!(ymd.len(), 10);
        assert_eq!(&ymd[4..5], "-");
        assert_eq!(&ymd[7..8], "-");
        let tm = fmt_ts_local(1_700_000_000_000);
        assert_eq!(tm.len(), 8);
        assert_eq!(&tm[2..3], ":");
        assert_eq!(&tm[5..6], ":");
        assert_eq!(local_ymd(0), "1970-01-01");
    }

    #[test]
    fn read_missing_config_returns_comment_only_without_empty_object() {
        let dir = temp_dir("readcfg");
        let cf = ConfigFileSpec {
            key: "k".into(),
            label: "K".into(),
            path: dir.join("missing.json").to_string_lossy().to_string(),
            ..Default::default()
        };
        let text = read_config_file_text(&cf);
        assert!(text.contains("读取文件失败"), "text={text}");
        assert!(!text.contains("{}"), "读取失败不能伪造空对象：{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_config_validates_backs_up_and_keeps_original_on_failure() {
        let dir = temp_dir("writecfg");
        let target = dir.join("conf.json");
        std::fs::write(&target, "{\"old\": 1}\n").unwrap();
        let mut cf = ConfigFileSpec {
            key: "k".into(),
            label: "K".into(),
            path: target.to_string_lossy().to_string(),
            ..Default::default()
        };

        // 根节点非对象：直接拒绝，不改文件
        let (ok, msg) = write_config_checked(&cf, "[1,2]");
        assert!(!ok && msg.contains("对象"), "{msg}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"old\": 1}\n");

        // 校验失败：原文件保持，临时文件清理，备份不产生
        cf.validate = Some(vec!["cmd /c exit /b 3".into()]);
        let (ok, msg) = write_config_checked(&cf, "{\"new\": 2}");
        assert!(!ok && msg.contains("退出码 3"), "{msg}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"old\": 1}\n");
        assert!(!dir.join("conf.tmp.json").exists());
        assert!(!dir.join("conf.bak.json").exists());

        // 校验成功：写临时文件路径替换 {file}，成功保存并生成 .bak
        cf.validate = Some(vec!["if not exist \"{file}\" exit /b 9".into()]);
        let (ok, msg) = write_config_checked(&cf, "{\"new\": 2}");
        assert!(ok, "{msg}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\n  \"new\": 2\n}");
        assert_eq!(std::fs::read_to_string(dir.join("conf.bak.json")).unwrap(), "{\"old\": 1}\n");
        assert!(!dir.join("conf.tmp.json").exists());

        // 无旧文件 + 校验失败：不误称已回滚，且不留下目标文件
        let target2 = dir.join("fresh.json");
        let cf2 = ConfigFileSpec {
            key: "k2".into(),
            label: "K2".into(),
            path: target2.to_string_lossy().to_string(),
            validate: Some(vec!["cmd /c exit /b 5".into()]),
            ..Default::default()
        };
        let (ok, msg) = write_config_checked(&cf2, "{\"a\": 1}");
        assert!(!ok && !msg.contains("回滚"), "{msg}");
        assert!(!target2.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shell_check_reads_large_output_without_deadlock_and_decodes_gbk() {
        let dir = temp_dir("shellcheck");
        // 输出约 66KB，远超 Windows 管道缓冲区；并发读取时应在 20s 内返回成功。
        let start = Instant::now();
        let (code, out) = run_shell_checked(
            "for /l %i in (1,1,6000) do @echo 1234567890",
            &dir,
            Duration::from_secs(10),
        )
        .expect("应成功执行");
        assert_eq!(code, 0);
        assert!(out.len() > 60_000, "输出长度 {}", out.len());
        assert!(start.elapsed() < Duration::from_secs(8), "耗时 {:?}", start.elapsed());

        // GBK 中文输出应被正确解码
        let (_, zh) = run_shell_checked("echo 配置校验通过", &dir, Duration::from_secs(10)).unwrap();
        assert!(zh.contains("配置校验通过"), "zh={zh}");

        // 超时强杀
        let err = run_shell_checked(
            "ping -n 10 127.0.0.1 >nul",
            &dir,
            Duration::from_millis(400),
        )
        .unwrap_err();
        assert!(err.contains("超时"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_result_lines_include_account_and_quotas() {
        let res = ail_core::ai::TokenCheckResult {
            ok: true,
            has_token: true,
            limit: 5000,
            remaining: 4999,
            reset: 1_700_000_000,
            login: "tester".into(),
            display_name: "Tester".into(),
            token_type: "Classic PAT".into(),
            scopes: "repo, workflow, gist, read:org, user, project, notifications, codespace, copilot".into(),
            search_limit: 30,
            search_remaining: 30,
            graphql_limit: 5000,
            graphql_remaining: 4999,
            message: "Token 有效 · @tester".into(),
        };
        let text = format_token_result(&res);
        assert!(text.contains("@tester"), "{text}");
        assert!(text.contains("Tester"), "{text}");
        assert!(text.contains("Classic PAT"), "{text}");
        assert!(text.contains("等 9 项"), "{text}");
        assert!(text.contains("4999/5000"), "{text}");
        assert!(text.contains("30/30"), "{text}");
        assert!(!text.contains("60 次/小时"), "{text}");
    }

    #[test]
    fn settings_auto_self_update_defaults_true() {
        let s: ail_core::models::AppSettings = serde_json::from_str("{}").unwrap();
        assert!(s.auto_check_self_update);
        let s2: ail_core::models::AppSettings = serde_json::from_str(r#"{"autoCheckSelfUpdate":false}"#).unwrap();
        assert!(!s2.auto_check_self_update);
    }

    #[test]
    fn update_restart_powershell_script_quotes_paths_and_waits_old_pid() {
        let s = restart_after_update_script(
            r"C:\Program Files\O'Brien\ailauncher.exe",
            r"C:\Program Files\O'Brien",
            4321,
        );
        assert!(s.contains(r"'C:\Program Files\O''Brien\ailauncher.exe'"), "{s}");
        assert!(s.contains(r"Set-Location -LiteralPath 'C:\Program Files\O''Brien'"), "{s}");
        assert!(s.contains("Get-Process -Id 4321"), "{s}");
        assert!(s.contains("WaitForExit(30000)"), "{s}");
        assert!(s.contains("& 'C:\\Program Files\\O''Brien\\ailauncher.exe'"), "{s}");
        assert!(!s.contains("Start-Process"), "{s}");
        assert_eq!(encode_utf16le_base64("A"), "QQA=");
        assert_eq!(encode_utf16le_base64("AB"), "QQBCAA==");
    }
}


