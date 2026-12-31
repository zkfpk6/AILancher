//! 版本检测 + 远程最新版本查询 + 下载安装 / 换版本（完整对齐 C# `UpdateManager`）。
//! 所有检查与安装都在后台线程执行；检查支持中止，安装进度与阶段实时写入共享状态供 UI 轮询。

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::HttpClient;
use crate::models::{AppSettings, ProcSpec, ServiceDef, UpdateSpec};
use crate::paths::AppPaths;
use crate::runner::{ServiceRunner, SvcState};
use crate::sys::CREATE_NO_WINDOW;
use crate::winutil::{abs_path, expand_env, file_version_info};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReleaseDto {
    pub tag: String,
    pub version: String,
    pub name: Option<String>,
    pub date: Option<String>,
    pub prerelease: bool,
    pub installable: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: i64,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStateDto {
    pub id: String,
    pub current: Option<String>,
    pub latest: Option<String>,
    pub latest_tag: Option<String>,
    pub available: bool,
    pub checked: bool,
    pub checking: bool,
    pub installing: bool,
    pub can_install: bool,
    pub error: Option<String>,
    pub note: Option<String>,
    pub kind: Option<String>,
    pub source: Option<String>,
    pub releases: Vec<UpdateReleaseDto>,
    /// 版本列表（releases）最近一次成功写入缓存的时间（Unix 毫秒）；旧缓存缺省为 None。
    #[serde(default)]
    pub releases_cached_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateProgress {
    pub phase: String,
    pub percent: i32,
    pub message: String,
    pub downloaded: u64,
    pub total: u64,
    /// 最近一次安装任务的命令与输出详情（最多保留 2000 行）。
    pub logs: Vec<String>,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckItemDto {
    pub id: String,
    pub status: String, // pending | checking | ok | error | cancelled
    pub current: Option<String>,
    pub latest: Option<String>,
    pub latest_tag: Option<String>,
    pub available: bool,
    pub source: Option<String>,
    pub error: Option<String>,
    pub note: Option<String>,
    pub elapsed_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckRunDto {
    pub running: bool,
    pub cancelled: bool,
    pub total: usize,
    pub done: usize,
    pub started_at: i64,
    pub finished_at: i64,
    pub items: Vec<CheckItemDto>,
}

struct Inner {
    states: HashMap<String, UpdateStateDto>,
    defs: Vec<ServiceDef>,
    checking: bool,
    run_id: u64,
    check_run: CheckRunDto,
    progress: HashMap<String, UpdateProgress>,
    install_result: HashMap<String, (bool, String)>,
}

pub struct UpdateManager {
    paths: AppPaths,
    runner: Arc<ServiceRunner>,
    settings_fn: Arc<dyn Fn() -> AppSettings + Send + Sync>,
    inner: Arc<Mutex<Inner>>,
    check_cancel: Mutex<Arc<AtomicBool>>,
    install_cancel: Mutex<Arc<AtomicBool>>,
    bad_token: Arc<Mutex<String>>,
    last_check: Arc<Mutex<Instant>>,
    run_seq: AtomicU64,
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn now_unix_sec() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn resolve_exe_candidate(raw: &str, base_cwd: Option<&str>) -> Option<PathBuf> {
    let expanded = expand_env(raw);
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        return Some(p);
    }
    let nested = trimmed.contains('\\') || trimmed.contains('/');
    if !nested {
        // 裸命令名（如 `node.exe` / `uv`）无法据此推导安装目录。
        return None;
    }
    if let Some(cwd) = base_cwd.map(|s| expand_env(s).trim().to_string()).filter(|s| !s.is_empty()) {
        let base = PathBuf::from(cwd);
        let base = if base.is_absolute() {
            base
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(base)
        };
        return Some(base.join(p));
    }
    Some(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(p))
}

/// 更新包解压目录：优先 `install.toDir`；老实例未配置时从 currentPath / 进程路径 / 工作目录推导。
fn effective_install_dir(spec: &UpdateSpec, def: &ServiceDef) -> (String, bool) {
    if let Some(d) = spec.to_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let abs = abs_path(d);
        if !abs.is_empty() {
            return (abs, false);
        }
    }
    let base_cwd = def
        .cwd
        .as_deref()
        .or_else(|| def.processes.first().and_then(|p| p.cwd.as_deref()));
    let mut exe_candidates: Vec<&str> = Vec::new();
    if let Some(cp) = spec.current_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        exe_candidates.push(cp);
    }
    for proc in &def.processes {
        let e = proc.exe.trim();
        if !e.is_empty() {
            exe_candidates.push(e);
        }
    }
    for cand in exe_candidates {
        if let Some(p) = resolve_exe_candidate(cand, base_cwd) {
            let dir = if p.is_dir() {
                Some(p)
            } else {
                p.parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .map(Path::to_path_buf)
            };
            if let Some(d) = dir {
                return (d.to_string_lossy().to_string(), true);
            }
        }
    }
    if let Some(cwd) = base_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let abs = abs_path(cwd);
        if !abs.is_empty() {
            return (abs, true);
        }
    }
    (String::new(), false)
}

/// 单文件更新目标：优先 `install.toPath`；未配置时回退到 currentPath 或主进程可执行文件路径。
fn effective_install_file(spec: &UpdateSpec, def: &ServiceDef) -> (String, bool) {
    if let Some(p) = spec.to_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let abs = abs_path(p);
        if !abs.is_empty() {
            return (abs, false);
        }
    }
    let base_cwd = def
        .cwd
        .as_deref()
        .or_else(|| def.processes.first().and_then(|p| p.cwd.as_deref()));
    if let Some(cp) = spec.current_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(p) = resolve_exe_candidate(cp, base_cwd).filter(|p| !p.is_dir()) {
            return (p.to_string_lossy().to_string(), true);
        }
    }
    for proc in &def.processes {
        let e = proc.exe.trim();
        if e.is_empty() {
            continue;
        }
        if let Some(p) = resolve_exe_candidate(e, base_cwd).filter(|p| !p.is_dir()) {
            return (p.to_string_lossy().to_string(), true);
        }
    }
    (String::new(), false)
}

impl UpdateManager {
    pub fn new(
        paths: AppPaths,
        runner: Arc<ServiceRunner>,
        settings_fn: Arc<dyn Fn() -> AppSettings + Send + Sync>,
    ) -> Self {
        let mut states: HashMap<String, UpdateStateDto> = HashMap::new();
        let cache_file = paths.data_dir().join("updates-cache.json");
        if let Ok(text) = std::fs::read_to_string(&cache_file) {
            if let Ok(dict) = serde_json::from_str::<HashMap<String, UpdateStateDto>>(&text) {
                for (k, mut v) in dict {
                    v.checking = false;
                    v.installing = false;
                    states.insert(k, v);
                }
            }
        }
        Self {
            paths,
            runner,
            settings_fn,
            inner: Arc::new(Mutex::new(Inner {
                states,
                defs: Vec::new(),
                checking: false,
                run_id: 0,
                check_run: CheckRunDto::default(),
                progress: HashMap::new(),
                install_result: HashMap::new(),
            })),
            check_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            install_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            bad_token: Arc::new(Mutex::new(String::new())),
            last_check: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(3600))),
            run_seq: AtomicU64::new(0),
        }
    }

    pub fn sync_defs(&self, defs: Vec<ServiceDef>) {
        // 先用实时本地文件/命令探测出最新 current（避免陈旧缓存里残留历史 bug 产生的错误版本号如 0.0.0.63），
        // 再拿锁更新状态，避免持锁期间读磁盘。若已有离线缓存的 latest，则同步重算 available。
        let mut detected: Vec<(String, String)> = Vec::new();
        for d in &defs {
            // 启动同步自愈只探测瞬时本地类型（exe 文件版本 / json 字段 / 手动版本），
            // 避免 cmd（秒级超时）或 uvcache（大量目录遍历）在 UI 线程阻塞启动；
            // 慢速类型的 current 由后台检查更新时刷新。
            let fast = d.update.as_ref().map(|u| {
                if u.current_version.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                    return true;
                }
                matches!(u.current_type.to_lowercase().as_str(), "exe" | "json" | "")
            }).unwrap_or(false);
            if fast {
                if let Some(cur) = self.detect_current(d) {
                    detected.push((d.id.clone(), cur));
                }
            }
        }
        let mut changed = false;
        {
            let mut g = self.inner.lock().unwrap();
            let keep: Vec<String> = defs.iter().map(|d| d.id.clone()).collect();
            g.states.retain(|k, _| keep.iter().any(|id| id.eq_ignore_ascii_case(k)));
            for (id, cur) in &detected {
                if let Some(st) = g.states.get_mut(id) {
                    if st.current.as_deref() != Some(cur.as_str()) {
                        st.current = Some(cur.clone());
                        changed = true;
                    }
                    if st.checked {
                        if let Some(latest) = st.latest.as_deref().filter(|s| !s.trim().is_empty()) {
                            let kind = st.kind.clone().or_else(|| {
                                defs.iter()
                                    .find(|d| d.id.eq_ignore_ascii_case(id))
                                    .and_then(|d| d.update.as_ref())
                                    .map(|u| u.kind.clone())
                            });
                            let avail = has_update(kind.as_deref(), latest, cur);
                            if st.available != avail {
                                st.available = avail;
                                changed = true;
                            }
                        }
                    }
                }
            }
            g.defs = defs;
        }
        if changed {
            self.save_cache();
        }
    }

    pub fn get(&self, id: &str) -> UpdateStateDto {
        let g = self.inner.lock().unwrap();
        let mut s = g.states.get(id).cloned().unwrap_or_else(|| {
            let def = g.defs.iter().find(|d| d.id.eq_ignore_ascii_case(id));
            let kind = def.and_then(|d| d.update.as_ref()).map(|u| u.kind.clone()).unwrap_or_else(|| "none".into());
            let note = def.and_then(|d| d.update.as_ref()).and_then(|u| u.note.clone());
            UpdateStateDto { id: id.to_string(), kind: Some(kind), note, ..Default::default() }
        });
        s.checking = g.checking && s.kind.as_deref().unwrap_or("none") != "none";
        s
    }

    pub fn list(&self) -> Vec<UpdateStateDto> {
        let g = self.inner.lock().unwrap();
        let checking = g.checking;
        g.defs
            .iter()
            .filter(|d| d.update.as_ref().map(|u| u.kind.to_lowercase() != "none").unwrap_or(false))
            .map(|d| {
                let mut s = g.states.get(&d.id).cloned().unwrap_or_else(|| UpdateStateDto {
                    id: d.id.clone(),
                    kind: d.update.as_ref().map(|u| u.kind.clone()),
                    note: d.update.as_ref().and_then(|u| u.note.clone()),
                    ..Default::default()
                });
                s.checking = checking;
                s
            })
            .collect()
    }

    pub fn updates(&self) -> HashMap<String, UpdateStateDto> {
        self.list().into_iter().map(|s| (s.id.clone(), s)).collect()
    }

    pub fn check_state(&self) -> CheckRunDto {
        self.inner.lock().unwrap().check_run.clone()
    }

    pub fn progress(&self, id: &str) -> Option<UpdateProgress> {
        self.inner.lock().unwrap().progress.get(id).cloned()
    }

    pub fn take_install_result(&self, id: &str) -> Option<(bool, String)> {
        self.inner.lock().unwrap().install_result.remove(id)
    }

    pub fn cancel_check(&self) {
        self.check_cancel.lock().unwrap().store(true, Ordering::SeqCst);
        // 立即把本轮标记为已中止并释放「检查中」状态：后台仍在等待响应的 HTTP 线程
        // 会自然收尾，但结果因 run_id 已过期而被丢弃，界面无需等最后一项超时。
        let mut g = self.inner.lock().unwrap();
        if g.check_run.running && !g.check_run.cancelled {
            g.check_run.cancelled = true;
            g.check_run.running = false;
            g.check_run.finished_at = now_unix_ms();
            for it in &mut g.check_run.items {
                if it.status == "pending" || it.status == "checking" {
                    it.status = "cancelled".into();
                    it.error = None;
                }
            }
            g.check_run.done = g
                .check_run
                .items
                .iter()
                .filter(|x| matches!(x.status.as_str(), "ok" | "error" | "cancelled"))
                .count();
            g.checking = false;
            for s in g.states.values_mut() {
                s.checking = false;
            }
        }
    }

    pub fn cancel_install(&self) {
        self.install_cancel.lock().unwrap().store(true, Ordering::SeqCst);
    }

    fn save_cache(&self) {
        let map: HashMap<String, UpdateStateDto> = {
            let g = self.inner.lock().unwrap();
            g.states.iter().filter(|(_, v)| v.checked).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        if map.is_empty() {
            return;
        }
        let cache_file = self.paths.data_dir().join("updates-cache.json");
        if let Ok(json) = serde_json::to_string_pretty(&map) {
            let tmp = cache_file.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &cache_file).or_else(|_| {
                    let _ = std::fs::remove_file(&cache_file);
                    std::fs::rename(&tmp, &cache_file)
                });
            }
        }
    }

    pub fn start_auto_timer(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            me.start_check(false, false);
            loop {
                std::thread::sleep(Duration::from_secs(6 * 3600));
                me.start_check(false, false);
            }
        });
    }

    pub fn start_check(self: &Arc<Self>, force: bool, manual: bool) {
        if !force {
            let mut last = self.last_check.lock().unwrap();
            if last.elapsed() < Duration::from_secs(300) {
                return;
            }
            *last = Instant::now();
        } else {
            *self.last_check.lock().unwrap() = Instant::now();
        }
        {
            let g = self.inner.lock().unwrap();
            if g.checking {
                if !manual {
                    return;
                }
            }
        }
        // 用户主动发起：先取消上一轮，再在新线程里启动（上一轮循环会快速自行退出）
        self.cancel_check();
        let cancel = Arc::new(AtomicBool::new(false));
        *self.check_cancel.lock().unwrap() = Arc::clone(&cancel);
        let run_id = self.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let me = Arc::clone(self);
        std::thread::spawn(move || me.run_check(force, manual, cancel, run_id));
    }

    fn run_check(&self, _force: bool, _manual: bool, cancel: Arc<AtomicBool>, run_id: u64) {
        let defs: Vec<ServiceDef> = {
            let mut g = self.inner.lock().unwrap();
            g.run_id = run_id;
            let mut list: Vec<ServiceDef> = g
                .defs
                .iter()
                .filter(|d| d.update.as_ref().map(|u| !u.kind.eq_ignore_ascii_case("none")).unwrap_or(false))
                .cloned()
                .collect();
            list.sort_by(|a, b| a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal));
            let items = list
                .iter()
                .map(|d| CheckItemDto {
                    id: d.id.clone(),
                    status: "pending".into(),
                    current: g.states.get(&d.id).and_then(|s| s.current.clone()),
                    note: d.update.as_ref().and_then(|u| u.note.clone()),
                    ..Default::default()
                })
                .collect();
            g.check_run = CheckRunDto {
                running: true,
                cancelled: false,
                total: list.len(),
                done: 0,
                started_at: now_unix_ms(),
                finished_at: 0,
                items,
            };
            g.checking = true;
            for s in g.states.values_mut() {
                s.checking = true;
            }
            list
        };

        let http = HttpClient::new(&(self.settings_fn)());
        // 多线程并行检查：每个服务一个任务，最多 8 个同时请求（服务数 <=8 时全部并行）。
        // 取消时界面由 cancel_check 立即收尾；这里结果带 run_id 校验，过期结果不会再写回。
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let workers = defs.len().min(8);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let cancel = cancel.clone();
                let http = &http;
                let next_idx = &next_idx;
                let defs = &defs;
                scope.spawn(move || loop {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::SeqCst);
                    let Some(def) = defs.get(idx) else { break };
                    {
                        let mut g = self.inner.lock().unwrap();
                        if g.run_id != run_id || cancel.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Some(it) = g.check_run.items.iter_mut().find(|x| x.id.eq_ignore_ascii_case(&def.id)) {
                            it.status = "checking".into();
                            it.error = None;
                        }
                    }
                    let t0 = Instant::now();
                    let res = self.check_one(def, http, &cancel);
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    self.apply_check_result(def, res, t0.elapsed().as_millis() as i64, run_id, &cancel);
                });
            }
        });
        let mut g = self.inner.lock().unwrap();
        if g.run_id != run_id {
            return;
        }
        if cancel.load(Ordering::SeqCst) {
            g.check_run.cancelled = true;
            for it in &mut g.check_run.items {
                if it.status == "pending" || it.status == "checking" {
                    it.status = "cancelled".into();
                    it.error = None;
                }
            }
        }
        g.check_run.running = false;
        g.check_run.finished_at = now_unix_ms();
        g.check_run.done = g
            .check_run
            .items
            .iter()
            .filter(|x| matches!(x.status.as_str(), "ok" | "error" | "cancelled"))
            .count();
        g.checking = false;
        for s in g.states.values_mut() {
            s.checking = false;
        }
        drop(g);
        self.save_cache();
    }

    fn apply_check_result(&self, def: &ServiceDef, res: CheckOneResult, elapsed: i64, run_id: u64, cancel: &AtomicBool) {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        if g.run_id != run_id || cancel.load(Ordering::SeqCst) {
            return;
        }
        let st = g.states.entry(def.id.clone()).or_insert_with(|| UpdateStateDto {
            id: def.id.clone(),
            ..Default::default()
        });
        let spec = def.update.as_ref().unwrap();
        st.kind = Some(spec.kind.clone());
        st.note = spec.note.clone();
        if let Some(c) = res.current.as_ref() {
            st.current = Some(c.clone());
        }
        st.source = res.source.clone();
        if res.cancelled {
            st.checking = false;
        } else if let Some(err) = &res.error {
            st.error = Some(err.clone());
            st.checking = false;
        } else {
            st.current = res.current.clone();
            st.latest = res.latest.clone();
            st.latest_tag = res.latest_tag.clone();
            st.available = res.available;
            st.releases = res.releases.clone();
            st.releases_cached_at = Some(now_unix_ms());
            st.error = None;
            st.checked = true;
            st.can_install = spec.install_type.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
            st.checking = false;
        }
        if let Some(it) = g.check_run.items.iter_mut().find(|x| x.id.eq_ignore_ascii_case(&def.id)) {
            it.elapsed_ms = elapsed;
            it.current = res.current.clone();
            it.source = res.source.clone();
            if res.cancelled {
                it.status = "cancelled".into();
                it.error = None;
            } else if let Some(err) = res.error {
                it.status = "error".into();
                it.error = Some(err);
            } else {
                it.status = "ok".into();
                it.latest = res.latest;
                it.latest_tag = res.latest_tag;
                it.available = res.available;
                it.error = None;
            }
        }
        g.check_run.done = g
            .check_run
            .items
            .iter()
            .filter(|x| matches!(x.status.as_str(), "ok" | "error" | "cancelled"))
            .count();
    }

    pub fn check_one(
        &self,
        def: &ServiceDef,
        http: &HttpClient,
        cancel: &AtomicBool,
    ) -> CheckOneResult {
        let Some(spec) = &def.update else {
            return CheckOneResult::err(crate::i18n::tr("该服务没有 update 配置"));
        };
        // 版本列表缓存：10 分钟内重复检查直接复用上次成功的 releases，减少 GitHub API 消耗；
        // 手动强制刷新/过期后仍会重新请求并覆盖缓存（时间戳随状态持久化到 updates-cache.json）。
        const RELEASES_CACHE_TTL_MS: i64 = 10 * 60 * 1000;
        if let Ok(g) = self.inner.lock() {
            if let Some(st) = g.states.get(&def.id) {
                if !st.releases.is_empty() {
                    if let Some(at) = st.releases_cached_at {
                        if now_unix_ms().saturating_sub(at) < RELEASES_CACHE_TTL_MS {
                            return CheckOneResult {
                                current: st.current.clone(),
                                latest: st.latest.clone(),
                                latest_tag: st.latest_tag.clone(),
                                available: st.available,
                                source: st.source.clone(),
                                error: None,
                                cancelled: false,
                                releases: st.releases.clone(),
                            };
                        }
                    }
                }
            }
        }
        let mut current = self.detect_current(def);
        let mut source = None;
        let fetched: Result<Vec<UpdateReleaseDto>, String> = match spec.kind.to_lowercase().as_str() {
            "github-release" => {
                source = Some(format!("https://github.com/{}", spec.repo.as_deref().unwrap_or("")));
                fetch_github_releases(http, &self.bad_token, spec, cancel)
            }
            "github-commits" => {
                source = Some(format!("https://github.com/{}", spec.repo.as_deref().unwrap_or("")));
                fetch_github_commits(http, &self.bad_token, spec)
            }
            "github-tags" => {
                source = Some(format!("https://github.com/{}/tags", spec.repo.as_deref().unwrap_or("")));
                fetch_github_tags(http, &self.bad_token, spec)
            }
            "pypi" => {
                source = Some(format!("https://pypi.org/project/{}/", spec.package.as_deref().unwrap_or("")));
                fetch_pypi(http, spec)
            }
            "npm" => {
                source = Some(format!("https://www.npmjs.com/package/{}", spec.package.as_deref().unwrap_or("")));
                fetch_npm(http, spec)
            }
            "feed" => {
                source = spec.feed_url.clone();
                fetch_feed(http, spec)
            }
            _ => Err(crate::i18n::tr("未知的 update.kind").into()),
        };
        match fetched {
            Ok(releases) => {
                if cancel.load(Ordering::Relaxed) {
                    return CheckOneResult {
                        cancelled: true,
                        current,
                        source,
                        ..Default::default()
                    };
                }
                let latest = releases.first().cloned();
                let mut avail = false;
                if let Some(l) = &latest {
                    if let Some(cur) = current.as_deref().filter(|s| !s.is_empty()) {
                        avail = has_update(Some(&spec.kind), &l.version, cur);
                    } else if spec.kind.eq_ignore_ascii_case("npm") && l.installable {
                        // npm 全局包尚未安装时也允许直接点「安装」。
                        avail = true;
                    }
                }
                CheckOneResult {
                    current: current.take(),
                    latest: latest.as_ref().map(|l| l.version.clone()),
                    latest_tag: latest.as_ref().map(|l| l.tag.clone()),
                    available: avail,
                    source,
                    releases,
                    ..Default::default()
                }
            }
            Err(e) => CheckOneResult {
                error: Some(friendly_error(&e)),
                current,
                source,
                ..Default::default()
            },
        }
    }

    pub fn install(self: &Arc<Self>, id: &str, tag: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        if g.states.get(id).map(|s| s.installing).unwrap_or(false) {
            return;
        }
        let entry = g.states.entry(id.to_string()).or_insert_with(|| UpdateStateDto {
            id: id.to_string(),
            ..Default::default()
        });
        entry.installing = true;
        g.progress.insert(
            id.to_string(),
            UpdateProgress {
                phase: "prepare".into(),
                percent: 0,
                message: crate::i18n::tr("准备安装").into(),
                downloaded: 0,
                total: 0,
                logs: Vec::new(),
                updated_at: now_unix_sec(),
            },
        );
        drop(g);
        let cancel = Arc::new(AtomicBool::new(false));
        *self.install_cancel.lock().unwrap() = Arc::clone(&cancel);
        let me = Arc::clone(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            let (ok, msg) = me.do_install(&id, tag, &cancel);
            let mut g = me.inner.lock().unwrap();
            if let Some(s) = g.states.get_mut(&id) {
                s.installing = false;
            }
            drop(g);
            me.set_prog(
                &id,
                if ok { "done" } else { "error" },
                if ok { 100 } else { -1 },
                &msg,
            );
            me.inner.lock().unwrap().install_result.insert(id.clone(), (ok, msg));
        });
    }

    fn set_prog(&self, id: &str, phase: &str, pct: i32, msg: &str) {
        let mut g = self.inner.lock().unwrap();
        let prev = g.progress.get(id).cloned().unwrap_or_default();
        g.progress.insert(
            id.to_string(),
            UpdateProgress {
                phase: phase.to_string(),
                percent: pct,
                message: msg.to_string(),
                downloaded: prev.downloaded,
                total: prev.total,
                logs: prev.logs,
                updated_at: now_unix_sec(),
            },
        );
    }

    fn set_download(&self, id: &str, phase: &str, done: u64, total: u64, pct: i32, msg: &str) {
        let mut g = self.inner.lock().unwrap();
        let prev = g.progress.get(id).cloned().unwrap_or_default();
        g.progress.insert(
            id.to_string(),
            UpdateProgress {
                phase: phase.to_string(),
                percent: pct,
                message: msg.to_string(),
                downloaded: done,
                total,
                logs: prev.logs,
                updated_at: now_unix_sec(),
            },
        );
    }

    /// 追加一行安装命令 / 控制台详情，同时写入下载窗口的日志区。
    fn log_line(&self, id: &str, line: &str) {
        let text = line.trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        let p = g.progress.entry(id.to_string()).or_insert_with(|| UpdateProgress {
            phase: "prepare".into(),
            percent: -1,
            message: String::new(),
            downloaded: 0,
            total: 0,
            logs: Vec::new(),
            updated_at: now_unix_sec(),
        });
        if p.logs.len() >= 2000 {
            p.logs.drain(..500);
        }
        p.logs.push(text.to_string());
        p.updated_at = now_unix_sec();
    }

    fn do_install(self: &Arc<Self>, id: &str, tag: Option<String>, cancel: &AtomicBool) -> (bool, String) {
        let def = self.runner.def(id).or_else(|| self.inner.lock().unwrap().defs.iter().find(|d| d.id.eq_ignore_ascii_case(id)).cloned());
        let Some(def) = def else { return (false, crate::i18n::tr("未找到服务").into()) };
        let Some(spec) = &def.update else { return (false, crate::i18n::tr("该服务没有配置更新信息").into()) };
        let Some(inst_type) = spec.install_type.as_deref().filter(|s| !s.is_empty()) else {
            return (false, crate::i18n::tr("该服务只支持检查版本，没有配置自动安装方式").into());
        };
        let st = self.get(id);
        let rel = match tag.as_deref().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            Some(t) => st
                .releases
                .iter()
                .find(|r| r.tag.eq_ignore_ascii_case(t) || r.version.eq_ignore_ascii_case(t))
                .cloned(),
            None => st.releases.first().cloned(),
        };
        let Some(rel) = rel else { return (false, crate::i18n::tr("没有找到可安装的版本，请先检查更新").into()) };
        if !rel.installable {
            return (false, crate::i18n::tr("该版本没有可用的安装资产").into());
        }

        let mut settings = (self.settings_fn)();
        // 下载安装包不带失效 token
        let bad = self.bad_token.lock().unwrap().clone();
        if !bad.is_empty() && settings.github_token.as_deref() == Some(bad.as_str()) {
            settings.github_token = None;
        }
        let http = HttpClient::new(&settings);
        let tmp_dir = std::env::temp_dir().join(format!(
            "ailancher-upd-{id}-{}",
            (now_unix_ms() as u64 & 0xFFFF_FFFF)
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);

        self.set_prog(id, "prepare", 0, &crate::tf!("准备安装 {}", rel.version));
        self.log_line(
            id,
            &crate::tf!(
                "目标服务：{}（{}），目标版本：{}（{}）",
                def.name,
                def.id,
                rel.version,
                rel.tag
            ),
        );
        if spec.stop_before {
            let running = matches!(self.runner.state(id), SvcState::Running | SvcState::Starting);
            if running {
                self.log_line(id, &crate::i18n::tr("安装前先停止正在运行的服务…"));
                let _ = self.runner.stop(id);
                std::thread::sleep(Duration::from_millis(900));
                self.log_line(id, &crate::i18n::tr("服务已停止"));
            }
            // 停完不一定真松口：进程可能还在收尾，或端口被外部程序占着。
            // 这时覆盖文件＝装到一半再也起不来，宁可提前退出并把占用者点名。
            if let Some(st) = def.status.as_ref().filter(|s| s.kind == "port" && s.port > 0) {
                let port = st.port as u16;
                let mut waited = 0u32;
                while waited < 10_000 && !crate::proc::is_port_bindable(port) {
                    std::thread::sleep(Duration::from_millis(200));
                    waited += 200;
                }
                if !crate::proc::is_port_bindable(port) {
                    let owner = crate::proc::port_owner_label(port)
                        .unwrap_or_else(|| crate::i18n::tr("其它进程").to_string());
                    let msg = crate::tf!(
                        "端口 {} 仍被占用（{}），已中止更新：先停止该程序再更新，避免覆盖正在运行的文件",
                        port,
                        owner
                    );
                    self.log_line(id, &msg);
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return (false, msg);
                }
            }
        }

        let inst_l = inst_type.to_lowercase();
        let command_needs_asset = inst_l == "command"
            && rel.asset_url.as_deref().map(|u| !u.is_empty()).unwrap_or(false);
        let mut asset_path: Option<PathBuf> = None;
        match inst_l.as_str() {
            "file" | "zip" | "targz" | "command" if inst_l != "command" || command_needs_asset => {
                let Some(url) = rel.asset_url.as_deref().filter(|u| !u.is_empty()) else {
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return (false, crate::i18n::tr("该版本没有匹配的下载资产").into());
                };
                let fname = rel.asset_name.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| {
                    url.split('?').next().unwrap_or(url).rsplit('/').next().unwrap_or("asset.bin").to_string()
                });
                let size_s = rel.asset_size.to_string();
                let cache_key = crate::cache::key(&[
                    "service-update",
                    url,
                    &rel.version,
                    &rel.tag,
                    &fname,
                    &size_s,
                ]);
                let dest = crate::cache::cache_path(self.paths.exe_dir(), &cache_key, &fname);
                self.set_prog(id, "download", 0, &crate::tf!("下载 {fname}"));
                let id_c = id.to_string();
                let fname_c = fname.clone();
                let id_log = id.to_string();
                let dest_log = dest.clone();
                let me_log = Arc::clone(self);
                let me_cb = Arc::clone(self);
                let last_cb = std::cell::Cell::new(0u128);
                let r = crate::cache::download_cached_traced(
                    &http,
                    self.paths.exe_dir(),
                    &cache_key,
                    &fname,
                    url,
                    rel.asset_size.max(0) as u64,
                    30 * 60 * 1000,
                    cancel,
                    &move |done, total| {
                        let total_n = total.unwrap_or(0);
                        let pct = if total_n > 0 { (done * 100 / total_n) as i32 } else { 0 };
                        let now = now_unix_ms() as u128;
                        if last_cb.get() == 0 || now.saturating_sub(last_cb.get()) >= 120 || total == Some(done) {
                            last_cb.set(now);
                            let msg = crate::tf!("正在下载 {fname_c}（{pct}%）");
                            me_cb.set_download(&id_c, "download", done, total_n, pct, &msg);
                        }
                    },
                    &move |cand| {
                        me_log.log_line(&id_log, &format!("$ GET {cand} -> {}", dest_log.display()));
                    },
                );
                if cancel.load(Ordering::Relaxed) {
                    self.log_line(id, &crate::i18n::tr("安装已被用户取消"));
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return (false, crate::i18n::tr("已中止安装").into());
                }
                let dl = match r {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&tmp_dir);
                        return (false, crate::tf!("下载失败：{e}"));
                    }
                };
                let dest = dl.path;
                if dl.from_cache {
                    self.log_line(
                        id,
                        &crate::tf!(
                            "命中下载缓存：{}（{:.2} MB）",
                            dest.display(),
                            dl.size as f64 / 1_048_576.0
                        ),
                    );
                } else {
                    self.log_line(
                        id,
                        &crate::tf!("下载完成：{}（{:.2} MB）", fname, dl.size as f64 / 1_048_576.0),
                    );
                }
                asset_path = Some(dest);
            }
            _ => {}
        }
        self.set_prog(id, "install", -1, &crate::tf!("正在应用 {}", rel.version));
        let apply_res: Result<(), String> = (|| match inst_type.to_lowercase().as_str() {
            "file" => {
                let (to, fallback) = effective_install_file(spec, &def);
                if to.is_empty() {
                    return Err(crate::i18n::tr("未配置 install.toPath，且无法从 currentPath 或进程路径推导目标文件").into());
                }
                if fallback {
                    self.log_line(id, &crate::tf!("未配置 install.toPath，自动使用 {}", to));
                }
                if let Some(parent) = Path::new(&to).parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                self.log_line(id, &crate::tf!("替换文件：{}", to));
                replace_file_with_backup(asset_path.as_ref().unwrap(), Path::new(&to))
            }
            "zip" => {
                let (dir, fallback) = effective_install_dir(spec, &def);
                if dir.is_empty() {
                    return Err(crate::i18n::tr("未配置 install.toDir，且无法从 currentPath、进程路径或工作目录推导安装目录").into());
                }
                if fallback {
                    self.log_line(id, &crate::tf!("未配置 install.toDir，自动使用 {}", dir));
                }
                std::fs::create_dir_all(&dir).ok();
                let archive = asset_path.as_ref().unwrap();
                self.log_line(
                    id,
                    &format!(
                        "$ tar.exe -xf \"{}\" -C \"{}\"",
                        archive.display(),
                        if spec.zip_strip_root { tmp_dir.join("unzipped").display().to_string() } else { dir.clone() }
                    ),
                );
                if spec.zip_strip_root {
                    let stage = tmp_dir.join("unzipped");
                    std::fs::create_dir_all(&stage).ok();
                    extract_archive(archive, &stage, false)?;
                    // 若解压结果只有单一顶层目录，提升一级；否则保持原结构
                    let entries: Vec<_> = std::fs::read_dir(&stage)
                        .map(|rd| rd.filter_map(|e| e.ok()).collect())
                        .unwrap_or_default();
                    let src_root = if entries.len() == 1 && entries[0].path().is_dir() {
                        entries[0].path()
                    } else {
                        stage.clone()
                    };
                    self.log_line(id, &crate::tf!("复制文件：{} → {}", src_root.display(), dir));
                    copy_dir_contents(&src_root, Path::new(&dir))?;
                } else {
                    extract_archive(archive, Path::new(&dir), false)?;
                }
                self.log_line(id, crate::i18n::tr("更新包解压完成"));
                Ok(())
            }
            "targz" => {
                let (dir, fallback) = effective_install_dir(spec, &def);
                if dir.is_empty() {
                    return Err(crate::i18n::tr("未配置 install.toDir，且无法从 currentPath、进程路径或工作目录推导安装目录").into());
                }
                if fallback {
                    self.log_line(id, &crate::tf!("未配置 install.toDir，自动使用 {}", dir));
                }
                std::fs::create_dir_all(&dir).ok();
                let archive = asset_path.as_ref().unwrap();
                self.log_line(
                    id,
                    &format!("$ tar.exe -xf \"{}\" -C \"{}\"", archive.display(), dir),
                );
                extract_archive(archive, Path::new(&dir), true)?;
                self.log_line(id, crate::i18n::tr("更新包解压完成"));
                Ok(())
            }
            "command" => {
                let dir_hint = if let Some(d) = spec.to_dir.as_deref().filter(|s| !s.trim().is_empty()) {
                    d.to_string()
                } else {
                    effective_install_dir(spec, &def).0
                };
                let asset_s = asset_path.as_deref().map(|p| p.to_str().unwrap_or("")).unwrap_or("");
                let tmp_s = tmp_dir.to_str().unwrap_or("");
                let repl = |s: &str| {
                    s.replace("{asset}", asset_s)
                        .replace("{version}", &rel.version)
                        .replace("{tag}", &rel.tag)
                        .replace("{tmp}", tmp_s)
                        .replace("{DIR}", &dir_hint)
                };
                let raw_exe = repl(spec.command_exe.as_deref().unwrap_or(""));
                let exe = resolve_command_path(&raw_exe);
                if exe.is_empty() {
                    return Err(crate::i18n::tr("未配置 install.commandExe").into());
                }
                let args: Vec<String> = spec
                    .command_args
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| repl(&a))
                    .collect();
                let mut shown = exe.clone();
                for a in &args {
                    shown.push(' ');
                    if a.contains(' ') || a.contains('"') {
                        shown.push('"');
                        shown.push_str(&a.replace('"', "\\\""));
                        shown.push('"');
                    } else {
                        shown.push_str(a);
                    }
                }
                self.log_line(id, &format!("$ {shown}"));
                let me_log = Arc::clone(self);
                let id_log = id.to_string();
                let log_cb = move |line: &str| me_log.log_line(&id_log, line);
                let (code, out) = run_command(&exe, &args, 1_200_000, Some(&log_cb));
                self.log_line(id, &crate::tf!("命令退出码：{code}"));
                if code != 0 {
                    return Err(crate::tf!("更新命令失败（退出码 {code}）：{}", tail_chars(&out, 400)));
                }
                Ok(())
            }
            other => Err(crate::tf!("未知的安装方式：{other}")),
        })();

        if let Err(e) = apply_res {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return (false, e);
        }

        let mut cur: Option<String> = None;
        if let Some(pinned) = spec.current_version.as_deref().filter(|s| !s.trim().is_empty()) {
            if !pinned.trim().is_empty() && !rel.version.is_empty() {
                if crate::svcgen::try_set_pinned_version(&self.paths, id, &rel.version) {
                    cur = Some(rel.version.clone());
                }
            }
        }
        if cur.is_none() {
            // 重新加载服务定义：安装后实例/配置可能发生变化，旧 def 里的路径/固定版本不能再用。
            let fresh = crate::config::ConfigStore::new(self.paths.clone())
                .load_services()
                .into_iter()
                .find(|d| d.id.eq_ignore_ascii_case(id));
            cur = self.detect_current(fresh.as_ref().unwrap_or(&def));
            if cur.is_none() && !rel.version.is_empty() {
                cur = Some(rel.version.clone());
            }
        }
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(s) = g.states.get_mut(id) {
                s.current = cur.or_else(|| Some(rel.version.clone()));
                s.installing = false;
                let kind = s.kind.clone();
                s.available = has_update(
                    kind.as_deref(),
                    s.latest.as_deref().unwrap_or(""),
                    s.current.as_deref().unwrap_or(""),
                );
            }
        }
        self.set_prog(id, "done", 100, &crate::tf!("已安装 {}", rel.version));
        self.log_line(id, &crate::tf!("已安装 {}，清理临时目录", rel.version));
        if let Some(p) = asset_path.as_ref() {
            crate::cache::remove_cached(p);
            self.log_line(id, &crate::tf!("已删除下载缓存：{}", p.display()));
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
        self.save_cache();
        (true, crate::tf!("已安装 {}", rel.version))
    }

    fn id_prog(&self, id: &str) -> UpdateProgress {
        self.progress(id).unwrap_or_default()
    }

    pub fn detect_current(&self, def: &ServiceDef) -> Option<String> {
        let spec = def.update.as_ref()?;
        if let Some(manual) = spec.current_version.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return Some(manual.to_string());
        }
        let kind = spec.current_type.to_lowercase();
        let mut exe = if kind == "cmd" {
            resolve_command_path(spec.current_path.as_deref().unwrap_or(""))
        } else {
            abs_path(spec.current_path.as_deref().unwrap_or(""))
        };
        if exe.is_empty() && (kind == "exe" || kind == "cmd") {
            exe = def
                .processes
                .first()
                .map(|p| if kind == "cmd" { resolve_command_path(&p.exe) } else { abs_path(&p.exe) })
                .unwrap_or_default();
        }
        let mut raw = match kind.as_str() {
            "cmd" => run_capture(&exe, spec.current_args.as_deref().unwrap_or(&[]), 8000).unwrap_or_default(),
            "file" => std::fs::read_to_string(&exe).unwrap_or_default(),
            "npm" => detect_npm_global(
                spec.package.as_deref().or(spec.current_name.as_deref()).unwrap_or(""),
            )
            .unwrap_or_default(),
            "json" => read_json_prop(&abs_path(spec.current_path.as_deref().unwrap_or("")), spec.current_property.as_deref().unwrap_or("")).unwrap_or_default(),
            "uvcache" => detect_uv_cache(spec.current_name.as_deref().or(spec.package.as_deref()).unwrap_or("")),
            _ => file_version_info(&exe)
                .map(|vi| {
                    vi.product_version
                        .or(vi.version)
                        .or(vi.product_name)
                        .unwrap_or_default()
                        .replace('+', "")
                        .trim()
                        .to_string()
                })
                .unwrap_or_default(),
        };
        if raw.trim().is_empty() {
            return None;
        }
        if let Some(re) = spec.current_regex.as_deref().filter(|s| !s.trim().is_empty()) {
            if let Ok(regex) = regex::Regex::new(re) {
                if let Some(cap) = regex.captures(&raw) {
                    if let Some(g1) = cap.get(1) {
                        raw = g1.as_str().to_string();
                    } else if let Some(g0) = cap.get(0) {
                        raw = g0.as_str().to_string();
                    }
                }
            }
        }
        let trimmed = raw.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

#[derive(Default)]
struct CheckOneResult {
    current: Option<String>,
    latest: Option<String>,
    latest_tag: Option<String>,
    available: bool,
    source: Option<String>,
    error: Option<String>,
    cancelled: bool,
    releases: Vec<UpdateReleaseDto>,
}

impl CheckOneResult {
    fn err(e: &str) -> Self {
        Self { error: Some(e.to_string()), ..Default::default() }
    }
}

fn friendly_error(msg: &str) -> String {
    let lower = msg.to_lowercase();
    if (lower.contains("403") && lower.contains("rate limit")) || lower.contains("403") && lower.contains("限流") || lower.contains("429") {
        return crate::i18n::tr("GitHub API 限流（HTTP 403/429）：请稍后重试；在「设置 → 网络与启动」填写 GitHub Token 可提升到 5000 次/小时").into();
    }
    if lower.contains("401") {
        return crate::i18n::tr("GitHub Token 无效或已过期（401），请到设置里检查").into();
    }
    msg.chars().take(300).collect()
}

type HttpRespAlias = crate::http::HttpResp;

fn gh_fetch(http: &HttpClient, bad_token: &Mutex<String>, url: &str, accept: &str) -> Result<HttpRespAlias, String> {
    // 批量检查不允许某一项用 25s×多阶段把整轮拖住；10s 足够正常 GitHub API 响应。
    const CHECK_TIMEOUT_MS: u32 = 10_000;
    let bad = bad_token.lock().unwrap().clone();
    let has_bad_override = bad == "__anon__";
    let mut client = http.clone();
    if has_bad_override {
        let mut s = http.settings().clone();
        s.github_token = None;
        client = HttpClient::new(&s);
    }
    let r = client.github(url, accept, CHECK_TIMEOUT_MS);
    if !has_bad_override {
        if let Ok(resp) = &r {
            if resp.status == 401 {
                *bad_token.lock().unwrap() = "__anon__".into();
                let mut s = http.settings().clone();
                s.github_token = None;
                return HttpClient::new(&s).github(url, accept, CHECK_TIMEOUT_MS);
            }
        }
    }
    r
}

fn tag_accepted(spec: &UpdateSpec, tag: &str) -> bool {
    if let Some(re) = spec.tag_regex.as_deref().filter(|s| !s.is_empty()) {
        if let Ok(r) = regex::Regex::new(re) {
            return r.is_match(tag);
        }
    }
    regex::Regex::new(r"^[vV]?\d").unwrap().is_match(tag)
}

fn clean_version(tag: &str) -> String {
    let v = tag.trim();
    if v.len() > 1 && (v.starts_with('v') || v.starts_with('V')) && v.as_bytes()[1].is_ascii_digit() {
        v[1..].to_string()
    } else {
        v.to_string()
    }
}

fn short_body(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn fetch_github_releases(
    http: &HttpClient,
    bad_token: &Mutex<String>,
    spec: &UpdateSpec,
    _cancel: &AtomicBool,
) -> Result<Vec<UpdateReleaseDto>, String> {
    let repo = spec.repo.as_deref().unwrap_or("");
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    let resp = gh_fetch(http, bad_token, &url, "application/vnd.github+json")?;
    if !resp.ok() {
        return Err(format!("GitHub API {}: {}", resp.status, short_body(&resp.text(), 120)));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| crate::tf!("JSON 解析失败：{e}"))?;
    let Some(arr) = v.as_array() else { return Err(crate::i18n::tr("GitHub API 返回格式异常").into()) };
    let asset_re = spec.asset_regex.as_deref().and_then(|s| regex::RegexBuilder::new(s).case_insensitive(true).build().ok());
    let mut list = Vec::new();
    for r in arr {
        if r.get("draft").and_then(|x| x.as_bool()) == Some(true) {
            continue;
        }
        let Some(tag) = r.get("tag_name").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) else { continue };
        if !tag_accepted(spec, tag) {
            continue;
        }
        let pre = r.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false);
        if pre && !spec.prerelease {
            continue;
        }
        let mut asset_name = None;
        let mut asset_url = None;
        let mut asset_size = 0i64;
        if let Some(re) = &asset_re {
            if let Some(assets) = r.get("assets").and_then(|a| a.as_array()) {
                for a in assets {
                    let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    if re.is_match(name) {
                        asset_name = Some(name.to_string());
                        asset_url = a.get("browser_download_url").and_then(|x| x.as_str()).map(|s| s.to_string());
                        asset_size = a.get("size").and_then(|x| x.as_i64()).unwrap_or(0);
                        break;
                    }
                }
            }
        }
        let has_inst = spec.install_type.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let installable = has_inst && (spec.install_type.as_deref().unwrap_or("").eq_ignore_ascii_case("command") || asset_url.is_some());
        list.push(UpdateReleaseDto {
            tag: tag.to_string(),
            version: clean_version(tag),
            name: r.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()),
            date: r.get("published_at").and_then(|x| x.as_str()).unwrap_or("").split('T').next().filter(|s| !s.is_empty()).map(|s| s.to_string()),
            prerelease: pre,
            installable,
            asset_name,
            asset_url,
            asset_size,
            notes: r.get("body").and_then(|x| x.as_str()).map(|s| s.to_string()),
        });
        if list.len() >= 15 {
            break;
        }
    }
    Ok(list)
}

fn fetch_github_commits(http: &HttpClient, bad_token: &Mutex<String>, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let repo = spec.repo.as_deref().unwrap_or("");
    // 取最近 30 个提交，版本列表才能像 Release 列表一样选择历史版本；
    // 更新脚本通过 `-Commit {tag}` 切换到指定提交重新编译。
    let url = format!("https://api.github.com/repos/{repo}/commits?per_page=30");
    let resp = gh_fetch(http, bad_token, &url, "application/vnd.github+json")?;
    if !resp.ok() {
        return Err(format!("GitHub API {}: {}", resp.status, short_body(&resp.text(), 120)));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| crate::tf!("JSON 解析失败：{e}"))?;
    let Some(arr) = v.as_array() else { return Err(crate::i18n::tr("GitHub API 返回格式异常").into()) };
    let installable = spec.install_type.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    let mut list = Vec::new();
    for c in arr {
        let sha = c.get("sha").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if sha.is_empty() {
            continue;
        }
        let msg = c.get("commit").and_then(|m| m.get("message")).and_then(|x| x.as_str()).map(|s| s.to_string());
        let date = c.get("commit").and_then(|m| m.get("author")).and_then(|a| a.get("date")).and_then(|x| x.as_str())
            .and_then(|s| s.split('T').next()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        let title = msg.as_deref().unwrap_or("").lines().next().unwrap_or("").to_string();
        list.push(UpdateReleaseDto {
            tag: sha.clone(),
            version: sha.chars().take(12).collect(),
            name: if title.is_empty() { None } else { Some(title) },
            date,
            prerelease: false,
            installable,
            asset_name: None,
            asset_url: None,
            asset_size: 0,
            notes: msg,
        });
        if list.len() >= 30 {
            break;
        }
    }
    if list.is_empty() {
        return Err(crate::i18n::tr("GitHub API 返回的提交列表为空").into());
    }
    Ok(list)
}

fn fetch_github_tags(http: &HttpClient, bad_token: &Mutex<String>, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let repo = spec.repo.as_deref().unwrap_or("");
    let url = format!("https://api.github.com/repos/{repo}/tags?per_page=100");
    let resp = gh_fetch(http, bad_token, &url, "application/vnd.github+json")?;
    if !resp.ok() {
        return Err(format!("GitHub API {}: {}", resp.status, short_body(&resp.text(), 120)));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| crate::tf!("JSON 解析失败：{e}"))?;
    let Some(arr) = v.as_array() else { return Err(crate::i18n::tr("GitHub API 返回格式异常").into()) };
    let mut list = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for t in arr {
        let Some(name) = t.get("name").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) else { continue };
        if !tag_accepted(spec, name) {
            continue;
        }
        let ver = clean_version(name);
        if !seen.insert(ver.to_lowercase()) {
            continue;
        }
        let date = t.get("commit").and_then(|c| c.get("date")).and_then(|x| x.as_str())
            .and_then(|s| s.split('T').next()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        list.push(UpdateReleaseDto {
            tag: name.to_string(),
            version: ver,
            name: None,
            date,
            prerelease: false,
            installable: false,
            asset_name: None,
            asset_url: None,
            asset_size: 0,
            notes: None,
        });
    }
    list.sort_by(|a, b| compare_versions(&b.version, &a.version).cmp(&0));
    list.truncate(15);
    Ok(list)
}

/// Electron 风格的 `latest.yml` 更新源：解析 version / files / releaseNotes。
fn fetch_feed(http: &HttpClient, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let feed_url = spec
        .feed_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| crate::i18n::tr("未配置 update.feedUrl").to_string())?;
    let resp = http.get(feed_url, 20_000)?;
    if !resp.ok() {
        return Err(format!("HTTP {}", resp.status));
    }
    let text = String::from_utf8_lossy(&resp.body);
    parse_feed_yml(&text, feed_url, spec)
}

fn resolve_relative_url(base: &str, rel: &str) -> String {
    let rel = rel.trim();
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    let root = if let Some(rest) = base.strip_prefix("https://") {
        rest.split('/').next().map(|h| format!("https://{h}")).unwrap_or_default()
    } else if let Some(rest) = base.strip_prefix("http://") {
        rest.split('/').next().map(|h| format!("http://{h}")).unwrap_or_default()
    } else {
        String::new()
    };
    if root.is_empty() {
        rel.to_string()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), rel.trim_start_matches('/'))
    }
}

fn parse_feed_yml(text: &str, feed_url: &str, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let mut version = String::new();
    let mut notes = String::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut in_files = false;
    let mut in_notes = false;
    let mut cur_url = String::new();
    let mut cur_size = 0i64;
    let push_cur = |files: &mut Vec<(String, u64)>, url: &mut String, size: &mut i64| {
        if !url.trim().is_empty() {
            files.push((url.trim().to_string(), (*size).max(0) as u64));
        }
        url.clear();
        *size = 0;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if in_notes {
            if !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.is_empty() && trimmed.contains(':') {
                in_notes = false;
            } else {
                notes.push_str(line.trim_start());
                notes.push('\n');
                continue;
            }
        }
        if let Some(v) = trimmed.strip_prefix("version:") {
            version = v.trim().trim_matches(['\'', '"']).to_string();
        } else if trimmed.starts_with("files:") {
            in_files = true;
        } else if trimmed.starts_with("releaseNotes:") {
            if in_files {
                push_cur(&mut files, &mut cur_url, &mut cur_size);
            }
            in_files = false;
            in_notes = true;
        } else if in_files {
            if let Some(v) = trimmed.strip_prefix("- url:") {
                push_cur(&mut files, &mut cur_url, &mut cur_size);
                cur_url = v.trim().trim_matches(['\'', '"']).to_string();
            } else if let Some(v) = trimmed.strip_prefix("url:") {
                cur_url = v.trim().trim_matches(['\'', '"']).to_string();
            } else if let Some(v) = trimmed.strip_prefix("size:") {
                cur_size = v.trim().parse::<i64>().unwrap_or(0);
            } else if !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.is_empty() {
                push_cur(&mut files, &mut cur_url, &mut cur_size);
                in_files = false;
            }
        }
    }
    if in_files {
        push_cur(&mut files, &mut cur_url, &mut cur_size);
    }
    if version.is_empty() {
        return Err(crate::i18n::tr("更新源缺少 version 字段").into());
    }
    let asset_re = spec
        .asset_regex
        .as_deref()
        .and_then(|s| regex::RegexBuilder::new(s).case_insensitive(true).build().ok());
    let picked = files
        .iter()
        .find(|(u, _)| asset_re.as_ref().map(|re| re.is_match(u)).unwrap_or(true))
        .or_else(|| files.first())
        .cloned();
    let installable = spec
        .install_type
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        && (picked.is_some() || spec.install_type.as_deref().map(|t| t.eq_ignore_ascii_case("command")).unwrap_or(false));
    Ok(vec![UpdateReleaseDto {
        tag: version.clone(),
        version,
        name: None,
        date: None,
        prerelease: false,
        installable,
        asset_name: picked.as_ref().map(|(u, _)| u.clone()),
        asset_url: picked.as_ref().map(|(u, _)| resolve_relative_url(feed_url, u)),
        asset_size: picked.map(|(_, s)| s as i64).unwrap_or(0),
        notes: if notes.trim().is_empty() { None } else { Some(notes.trim().to_string()) },
    }])
}

/// 供一键部署复用：拉取模板更新源的最新一个发布（GitHub Release / Feed）。
pub fn fetch_latest_release(settings: &AppSettings, spec: &UpdateSpec) -> Result<UpdateReleaseDto, String> {
    let http = HttpClient::new(settings);
    let bad = Mutex::new(String::new());
    let cancel = AtomicBool::new(false);
    let list = match spec.kind.to_lowercase().as_str() {
        "github-release" => fetch_github_releases(&http, &bad, spec, &cancel)?,
        "pypi" => fetch_pypi(&http, spec)?,
        "npm" => fetch_npm(&http, spec)?,
        "feed" => fetch_feed(&http, spec)?,
        "github-tags" => fetch_github_tags(&http, &bad, spec)?,
        "github-commits" => fetch_github_commits(&http, &bad, spec)?,
        other => return Err(crate::tf!("暂不支持自动部署的更新源：{other}")),
    };
    list.into_iter()
        .next()
        .ok_or_else(|| crate::i18n::tr("更新源没有可用版本").to_string())
}

fn fetch_pypi(http: &HttpClient, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let pkg = spec.package.as_deref().unwrap_or("");
    let url = format!("https://pypi.org/pypi/{pkg}/json");
    let resp = http.get(&url, 10_000)?;
    if !resp.ok() {
        return Err(format!("PyPI {}", resp.status));
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| crate::tf!("JSON 解析失败：{e}"))?;
    let latest = v.get("info").and_then(|i| i.get("version")).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let summary = v.get("info").and_then(|i| i.get("summary")).and_then(|x| x.as_str()).map(|s| s.to_string());
    let mut versions: Vec<String> = Vec::new();
    if let Some(obj) = v.get("releases").and_then(|r| r.as_object()) {
        for (k, val) in obj {
            if val.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
                versions.push(k.clone());
            }
        }
    }
    if versions.is_empty() && !latest.is_empty() {
        versions.push(latest.clone());
    }
    versions.sort_by(|a, b| compare_versions(b, a).cmp(&0));
    versions.dedup();
    versions.truncate(15);
    if !latest.is_empty() && !versions.contains(&latest) {
        versions.insert(0, latest.clone());
    }
    let mut dates = HashMap::new();
    if let Some(obj) = v.get("releases").and_then(|r| r.as_object()) {
        for (k, val) in obj {
            if let Some(first) = val.as_array().and_then(|a| a.first()) {
                let dt = first.get("upload_time_iso_8601").or_else(|| first.get("upload_time"))
                    .and_then(|x| x.as_str()).unwrap_or("").split('T').next().unwrap_or("").to_string();
                if !dt.is_empty() {
                    dates.insert(k.clone(), dt);
                }
            }
        }
    }
    let installable = spec.install_type.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    Ok(versions
        .into_iter()
        .map(|ver| UpdateReleaseDto {
            tag: ver.clone(),
            version: ver.clone(),
            name: summary.clone(),
            date: dates.get(&ver).cloned(),
            prerelease: false,
            installable,
            asset_name: None,
            asset_url: None,
            asset_size: 0,
            notes: None,
        })
        .collect())
}

/// 解析 npm registry packument；独立成纯函数方便离线测试。
fn parse_npm_packument(raw: &str, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| crate::tf!("JSON 解析失败：{e}"))?;
    let latest = v
        .get("dist-tags")
        .and_then(|t| t.get("latest"))
        .and_then(|x| x.as_str())
        .or_else(|| v.get("version").and_then(|x| x.as_str()))
        .unwrap_or("")
        .trim()
        .to_string();
    let summary = v
        .get("description")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let mut timed: Vec<(String, String)> = Vec::new();
    if let Some(obj) = v.get("time").and_then(|t| t.as_object()) {
        for (k, val) in obj {
            if k == "created" || k == "modified" {
                continue;
            }
            if k.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                if let Some(ts) = val.as_str() {
                    timed.push((k.clone(), ts.to_string()));
                }
            }
        }
    }
    timed.sort_by(|a, b| b.1.cmp(&a.1));
    let mut versions: Vec<String> = Vec::new();
    if !latest.is_empty() {
        versions.push(latest.clone());
    }
    for (ver, _) in &timed {
        if versions.len() >= 15 {
            break;
        }
        if !versions.iter().any(|x| x.eq_ignore_ascii_case(ver)) {
            versions.push(ver.clone());
        }
    }
    if versions.len() < 15 {
        if let Some(obj) = v.get("versions").and_then(|x| x.as_object()) {
            for k in obj.keys() {
                if versions.len() >= 15 {
                    break;
                }
                if !versions.iter().any(|x| x.eq_ignore_ascii_case(k)) {
                    versions.push(k.clone());
                }
            }
        }
    }
    if versions.is_empty() {
        return Err(crate::i18n::tr("npm registry 返回的版本列表为空").into());
    }
    let dates: HashMap<String, String> = timed
        .into_iter()
        .filter_map(|(ver, ts)| {
            let d = ts.split('T').next().unwrap_or("").trim().to_string();
            (!d.is_empty()).then_some((ver, d))
        })
        .collect();
    let installable = spec.install_type.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
    Ok(versions
        .into_iter()
        .map(|ver| UpdateReleaseDto {
            tag: ver.clone(),
            version: ver.clone(),
            name: summary.clone(),
            date: dates.get(&ver).cloned(),
            prerelease: false,
            installable,
            asset_name: None,
            asset_url: None,
            asset_size: 0,
            notes: None,
        })
        .collect())
}

fn fetch_npm(http: &HttpClient, spec: &UpdateSpec) -> Result<Vec<UpdateReleaseDto>, String> {
    let pkg = spec.package.as_deref().unwrap_or("").trim();
    if pkg.is_empty() {
        return Err(crate::i18n::tr("未配置 npm 包名").into());
    }
    let enc = pkg.replace('/', "%2F");
    let url = format!("https://registry.npmjs.org/{enc}");
    let resp = http.get(&url, 20_000)?;
    if !resp.ok() {
        return Err(format!("npm registry {}", resp.status));
    }
    parse_npm_packument(&resp.text(), spec)
}

/// 读取本机 npm 全局安装目录里的包版本；用于 `currentType = "npm"`。
fn detect_npm_global(pkg: &str) -> Option<String> {
    let pkg = pkg.trim().trim_start_matches('/');
    if pkg.is_empty() {
        return None;
    }
    let rel = pkg.replace('/', "\\");
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(out) = run_capture(
        "cmd.exe",
        &["/D".to_string(), "/C".to_string(), "npm root -g".to_string()],
        6000,
    ) {
        for line in out.lines().rev() {
            let t = line.trim();
            if !t.is_empty() && t.contains("node_modules") {
                roots.push(PathBuf::from(t));
                break;
            }
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(appdata).join("npm").join("node_modules"));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        if !pf.trim().is_empty() {
            roots.push(PathBuf::from(pf).join("nodejs").join("node_modules"));
        }
    }
    for root in roots {
        let manifest = root.join(&rel).join("package.json");
        let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
        let text = text.trim_start_matches('\u{feff}');
        let Ok(v) = serde_json::from_str::<Value>(text) else { continue };
        if let Some(ver) = v.get("version").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(ver.to_string());
        }
    }
    None
}

fn detect_uv_cache(pkg: &str) -> String {
    if pkg.trim().is_empty() {
        return String::new();
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return String::new() };
    let base = PathBuf::from(local).join("uv").join("cache").join("archive-v0");
    if !base.is_dir() {
        return String::new();
    }
    let needle = format!("{}-", pkg.replace('-', "_")).to_lowercase();
    let dist_suffix = ".dist-info";
    // uv 把 wheel 解包到 archive-v0/<hash>/，dist-info 通常就在第一层。
    // 只扫每个 hash 目录的直接子项，避免递归进包内成千上万个源码/资源目录导致检查更新卡 30 秒。
    let mut best = String::new();
    let Ok(top) = std::fs::read_dir(&base) else { return String::new() };
    // uv 也会在同一 archive 目录放少量其他内容；数量上限放宽到 5000，正常只有几百个。
    for entry in top.filter_map(|e| e.ok()).take(5000) {
        if !entry.path().is_dir() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(entry.path()) else { continue };
        for child in rd.filter_map(|e| e.ok()) {
            let name = child.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            if lower.starts_with(&needle) && lower.ends_with(dist_suffix) {
                let ver = &name[needle.len()..name.len() - dist_suffix.len()];
                if !ver.is_empty() && (best.is_empty() || compare_versions(ver, &best) > 0) {
                    best = ver.to_string();
                }
            }
        }
    }
    best
}

fn read_json_prop(path: &str, prop: &str) -> Option<String> {
    if path.is_empty() || !Path::new(path).is_file() {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let mut cur: Value = serde_json::from_str(&text).ok()?;
    for seg in prop.split('.').filter(|s| !s.is_empty()) {
        cur = if cur.is_object() {
            cur.get(seg)?.clone()
        } else if cur.is_array() {
            cur.get(seg.parse::<usize>().ok()?)?.clone()
        } else {
            return None;
        };
    }
    match cur {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// 命令路径解析：带目录分隔符或绝对路径按当前目录/环境变量展开；裸命令名（如 uvx.exe、
/// powershell.exe）保持原样交给 Command 按 PATH 查找，不能错误地拼到程序当前目录。
pub(crate) fn resolve_command_path(s: &str) -> String {
    let expanded = crate::command::expand_env_vars(s.trim());
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.contains('\\') || trimmed.contains('/') {
        abs_path(trimmed)
    } else {
        trimmed.to_string()
    }
}

fn run_capture(exe: &str, args: &[String], timeout_ms: u64) -> Option<String> {
    if exe.is_empty() {
        return None;
    }
    let bare = !Path::new(exe).is_absolute() && !exe.contains('\\') && !exe.contains('/');
    if !bare && !Path::new(exe).is_file() {
        return None;
    }
    let mut cmd = Command::new(exe);
    cmd.args(args);
    if let Some(parent) = Path::new(exe).parent().filter(|p| !p.as_os_str().is_empty() && p.is_dir()) {
        cmd.current_dir(parent);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let mut so = child.stdout.take().map(std::io::BufReader::new);
    let mut se = child.stderr.take().map(std::io::BufReader::new);
    let t_so = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(ref mut r) = so {
            let _ = r.read_to_string(&mut s);
        }
        s
    });
    let t_se = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(ref mut r) = se {
            let _ = r.read_to_string(&mut s);
        }
        s
    });
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if t0.elapsed().as_millis() as u64 > timeout_ms {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => return None,
        }
    }
    let out = t_so.join().unwrap_or_default();
    let err = t_se.join().unwrap_or_default();
    Some(format!("{out}\n{err}"))
}

fn pump_cmd_stream<R: Read>(
    mut reader: R,
    sink: Arc<Mutex<String>>,
    log: Option<&(dyn Fn(&str) + Send + Sync)>,
) {
    let mut buf = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();
    let mut flush = |raw: &mut Vec<u8>| {
        if raw.is_empty() {
            return;
        }
        let line = crate::runner::decode_console_bytes(raw);
        raw.clear();
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        if line.trim().is_empty() {
            return;
        }
        {
            let mut g = sink.lock().unwrap();
            g.push_str(&line);
            g.push('\n');
            if g.len() > 200_000 {
                let keep = g.len() - 150_000;
                let mut cut = keep;
                while cut < g.len() && !g.is_char_boundary(cut) {
                    cut += 1;
                }
                g.drain(..cut);
            }
        }
        if let Some(cb) = log {
            cb(&line);
        }
    };
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' || b == b'\r' {
                        flush(&mut pending);
                    } else {
                        pending.push(b);
                        if pending.len() >= 8192 {
                            flush(&mut pending);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    flush(&mut pending);
}

fn run_command(
    exe: &str,
    args: &[String],
    timeout_ms: u64,
    log: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> (i32, String) {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = crate::tf!("启动失败：{e}");
            if let Some(cb) = log {
                cb(&msg);
            }
            return (-1, msg);
        }
    };
    let out_buf = Arc::new(Mutex::new(String::new()));
    let err_buf = Arc::new(Mutex::new(String::new()));
    let (code, timed_out) = std::thread::scope(|scope| {
        let h_out = child.stdout.take().map(|r| {
            let sink = out_buf.clone();
            scope.spawn(move || pump_cmd_stream(r, sink, log))
        });
        let h_err = child.stderr.take().map(|r| {
            let sink = err_buf.clone();
            scope.spawn(move || pump_cmd_stream(r, sink, log))
        });
        let t0 = Instant::now();
        let mut code = -1i32;
        let mut timed_out = false;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    code = status.code().unwrap_or(-1);
                    break;
                }
                Ok(None) => {
                    if t0.elapsed().as_millis() as u64 > timeout_ms {
                        let _ = child.kill();
                        let _ = child.wait();
                        timed_out = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => break,
            }
        }
        if let Some(h) = h_out {
            let _ = h.join();
        }
        if let Some(h) = h_err {
            let _ = h.join();
        }
        (code, timed_out)
    });
    if timed_out {
        let msg = crate::i18n::tr("命令超时");
        if let Some(cb) = log {
            cb(&msg);
        }
        return (-1, msg.into());
    }
    let out = format!(
        "{}\n{}",
        out_buf.lock().map(|g| g.clone()).unwrap_or_default(),
        err_buf.lock().map(|g| g.clone()).unwrap_or_default()
    );
    (code, out)
}

/// 解压 zip / tar.gz 到目标目录（优先调用系统自带 bsdtar，支持 zip）。
pub fn extract_archive(archive: &Path, dest: &Path, targz: bool) -> Result<(), String> {
    std::fs::create_dir_all(dest).ok();
    let tar_exe = format!("{}\\System32\\tar.exe", std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()));
    // 先列目录做 zip-slip 检查
    let mut list_cmd = Command::new(&tar_exe);
    list_cmd
        .arg("-tf")
        .arg(archive)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        list_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let listing = list_cmd.output();
    if let Ok(out) = listing {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            for entry in text.lines() {
                let e = entry.trim();
                if e.starts_with('/') || e.starts_with('\\') || e.contains("..") || e.contains(':') {
                    return Err(crate::tf!("压缩包含不安全路径：{e}"));
                }
            }
        }
    }
    let mut cmd = Command::new(&tar_exe);
    if targz {
        cmd.args(["-xzf"]);
    } else {
        cmd.arg("-xf");
    }
    cmd.arg(archive).arg("-C").arg(dest);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| crate::tf!("调用 tar.exe 失败：{e}"))?;
    if !out.status.success() {
        return Err(crate::tf!("解压失败：{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).ok();
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_contents(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| crate::tf!("写入 {} 失败：{e}", to.display()))?;
        }
    }
    Ok(())
}

/// 用下载好的新文件替换目标文件；Windows 上 `rename` 不能覆盖已存在目标，
/// 因此先把旧文件改名为 `.bak`，替换失败时回滚旧文件，成功则保留 `.bak`。
fn replace_file_with_backup(asset: &Path, to: &Path) -> Result<(), String> {
    if matches!(std::fs::symlink_metadata(to), Ok(m) if m.is_dir()) {
        return Err(crate::tf!("目标路径是目录，无法作为文件替换：{}", to.display()));
    }
    let bak = PathBuf::from(format!("{}.bak", to.to_string_lossy()));
    let existed = to.is_file();
    if existed {
        if bak.exists() {
            std::fs::remove_file(&bak).map_err(|e| crate::tf!("清理旧备份失败：{e}"))?;
        }
        std::fs::rename(to, &bak).map_err(|e| crate::tf!("备份旧文件失败（可能正被占用）：{e}"))?;
    }
    match std::fs::rename(asset, to) {
        Ok(()) => Ok(()),
        Err(e) => {
            if existed {
                let _ = std::fs::rename(&bak, to);
            }
            Err(crate::tf!("替换文件失败：{e}"))
        }
    }
}

fn tail_chars(s: &str, n: usize) -> String {
    let t = s.trim();
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= n {
        t.to_string()
    } else {
        chars[chars.len() - n..].iter().collect()
    }
}

/// 两个版本标识是否指向同一个发布。`github-commits` 的 current 可能按 regex 截成 7/12 位，
/// 而 latest/本地完整 SHA 是 40 位，二者只要互为前缀就算同一提交；普通版本仍走数值比较。
pub fn releases_equal(kind: Option<&str>, a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() || b.is_empty() {
        return a == b;
    }
    if kind.map(|k| k.eq_ignore_ascii_case("github-commits")).unwrap_or(false) {
        let al = a.trim_start_matches(['v', 'V']).to_ascii_lowercase();
        let bl = b.trim_start_matches(['v', 'V']).to_ascii_lowercase();
        return al.starts_with(&bl) || bl.starts_with(&al);
    }
    compare_versions(a, b) == 0
}

/// 远端 latest 是否确实比本机 current 新。提交哈希没有大小顺序，只能判断是否相等。
pub fn has_update(kind: Option<&str>, latest: &str, current: &str) -> bool {
    let latest = latest.trim();
    let current = current.trim();
    if latest.is_empty() || current.is_empty() {
        return false;
    }
    if kind.map(|k| k.eq_ignore_ascii_case("github-commits")).unwrap_or(false) {
        !releases_equal(Some("github-commits"), latest, current)
    } else {
        compare_versions(latest, current) > 0
    }
}

pub fn compare_versions(a: &str, b: &str) -> i32 {
    let split = |raw: &str| -> (String, Option<String>) {
        let s = raw.trim().trim_start_matches(['v', 'V']);
        // 只有形如 `1.2.3-rc1` 的语义化版本才把 '-' 后视为预发布段；日期/提交号等标签保留完整数字序列。
        // 这里纯字符判断，避免每次比较都编译正则（批量检查/排序会调用很多次）。
        let core: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let is_semver_core = s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
            && core.split('.').count() >= 2
            && core.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if !is_semver_core {
            return (s.to_string(), None);
        }
        let main = s.split(['-', '+']).next().unwrap_or(s).to_string();
        let pre = s
            .split_once('-')
            .map(|(_, rest)| rest.split('+').next().unwrap_or(rest).trim().to_lowercase())
            .filter(|p| !p.is_empty());
        (main, pre)
    };
    let nums = |s: &str| -> Vec<i64> {
        let mut out = Vec::new();
        let mut cur: Option<i64> = None;
        for ch in s.chars() {
            if let Some(d) = ch.to_digit(10) {
                let v = cur.unwrap_or(0).saturating_mul(10).saturating_add(d as i64);
                cur = Some(v);
            } else if let Some(v) = cur.take() {
                out.push(v);
            }
        }
        if let Some(v) = cur {
            out.push(v);
        }
        out
    };
    let (ma, pa) = split(a);
    let (mb, pb) = split(b);
    let na = nums(&ma);
    let nb = nums(&mb);
    if !na.is_empty() || !nb.is_empty() {
        for i in 0..na.len().max(nb.len()) {
            let x = na.get(i).copied().unwrap_or(0);
            let y = nb.get(i).copied().unwrap_or(0);
            if x != y {
                return if x > y { 1 } else { -1 };
            }
        }
        // 主版本号相同：正式版 > 预发布版；两个预发布版按段比较（数字段按数值，其余字典序）。
        match (pa, pb) {
            (None, None) => return 0,
            (None, Some(_)) => return 1,
            (Some(_), None) => return -1,
            (Some(x), Some(y)) => {
                let xs: Vec<&str> = x.split('.').collect();
                let ys: Vec<&str> = y.split('.').collect();
                for i in 0..xs.len().max(ys.len()) {
                    let (u, v) = (xs.get(i).copied(), ys.get(i).copied());
                    match (u, v) {
                        (None, None) => break,
                        (None, Some(_)) => return -1,
                        (Some(_), None) => return 1,
                        (Some(u), Some(v)) => {
                            if u == v {
                                continue;
                            }
                            return match (u.parse::<i64>(), v.parse::<i64>()) {
                                (Ok(x), Ok(y)) => if x > y { 1 } else { -1 },
                                (Ok(_), Err(_)) => -1,
                                (Err(_), Ok(_)) => 1,
                                (Err(_), Err(_)) => if u > v { 1 } else { -1 },
                            };
                        }
                    }
                }
                return 0;
            }
        }
    }
    let ta = a.trim().trim_start_matches(['v', 'V']);
    let tb = b.trim().trim_start_matches(['v', 'V']);
    if ta == tb {
        0
    } else if ta > tb {
        1
    } else {
        -1
    }
}

#[allow(dead_code)]
fn unused_proc(_: &ProcSpec, _: &Path) {}

/// 启动器自身的 GitHub 仓库（关于页「检查更新」查询这里的最新 Release）。
pub const SELF_REPO: &str = "zkfpk6/AILancher";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateInfo {
    pub current: String,
    pub latest: String,
    pub tag: String,
    pub name: String,
    pub html_url: String,
    pub published_at: String,
    pub notes: String,
    pub has_update: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: i64,
}

/// 应用内自动更新结果（用于重启前向用户展示）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateInstallResult {
    pub version: String,
    pub exe_path: String,
    pub backup_path: String,
    pub copied_files: Vec<String>,
    pub warnings: Vec<String>,
}

fn find_named_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth > 5 || !dir.is_dir() {
        return None;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return Some(p);
            }
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(found) = find_named_file(&p, name, depth + 1) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn find_extracted_root(extract_dir: &Path) -> PathBuf {
    // 发布 zip 一般把文件包在 `AILancher/` 目录内；若只有单个目录则作为包根。
    if let Ok(rd) = std::fs::read_dir(extract_dir) {
        let entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        if entries.len() == 1 && entries[0].is_dir() {
            return entries[0].clone();
        }
    }
    extract_dir.to_path_buf()
}

fn update_swap_path(target: &Path) -> PathBuf {
    let fname = target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "ailauncher.exe".into());
    target.with_file_name(format!("{fname}.swap-{}", std::process::id()))
}

/// 启动时清理上一轮自更新留下的交换文件与历史备份（`.swap-*` / `.old-*`）。
/// 升级不再保留旧版本，删不掉的残留在下次启动补删。
pub fn clean_update_leftovers(exe_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(exe_dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        let is_leftover = name.starts_with("ailauncher.exe.swap-")
            || name.starts_with("ailauncher.exe.old-");
        if is_leftover {
            let p = e.path();
            if std::fs::remove_file(&p).is_ok() {
                crate::applog::info(&format!("[update] 已清理旧版本残留 {}", p.display()));
            }
        }
    }
}

/// 下载并就地安装启动器自身的更新：替换当前 exe，并把发布包里的内置模板与更新记录同步到程序目录。
/// 调用方负责退出当前进程并拉起新 exe。
pub fn install_self_update(
    settings: &AppSettings,
    info: &SelfUpdateInfo,
    current_exe: &Path,
    progress: &dyn Fn(u64, Option<u64>),
    stage: &dyn Fn(&'static str),
    log: &dyn Fn(&str),
) -> Result<SelfUpdateInstallResult, String> {
    stage("download");
    if !info.has_update {
        return Err(crate::i18n::tr("当前已经是最新版本").into());
    }
    let url = info
        .asset_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| crate::i18n::tr("该版本没有提供可下载的发布附件，请前往发布页手动下载").to_string())?;
    if !current_exe.is_file() {
        return Err(crate::tf!("找不到当前程序文件：{}", current_exe.display()));
    }
    let suffix = if url.to_ascii_lowercase().contains(".zip") { ".zip" } else if url.to_ascii_lowercase().contains(".exe") { ".exe" } else { "" };
    let install_dir = current_exe.parent().unwrap_or_else(|| Path::new("."));
    let tmp_root = std::env::temp_dir().join(format!("AILancher-update-{}-{}", info.latest, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).map_err(|e| crate::tf!("创建更新缓存目录失败：{e}"))?;
    let cleanup = |dir: &Path| { let _ = std::fs::remove_dir_all(dir); };
    let asset_name = info
        .asset_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("AILancher-v{}-win64{}", info.latest, if suffix.is_empty() { ".zip" } else { suffix }));
    let size_s = info.asset_size.to_string();
    let cache_key = crate::cache::key(&[
        "self-update",
        url,
        &info.latest,
        &asset_name,
        &size_s,
    ]);
    let dl_path = crate::cache::cache_path(install_dir, &cache_key, &asset_name);
    log(&crate::tf!("当前版本 v{}，目标版本 v{}", info.current, info.latest));
    let dl_path_log = dl_path.clone();
    let client = HttpClient::new(settings);
    let cancel = AtomicBool::new(false);
    let dl = match crate::cache::download_cached_traced(
        &client,
        install_dir,
        &cache_key,
        &asset_name,
        url,
        info.asset_size.max(0) as u64,
        120_000,
        &cancel,
        progress,
        &|cand| log(&format!("$ GET {cand} -> {}", dl_path_log.display())),
    ) {
        Ok(v) => v,
        Err(e) => {
            cleanup(&tmp_root);
            return Err(crate::tf!("下载更新失败：{e}"));
        }
    };
    let dl_path = dl.path;
    if dl.from_cache {
        log(&crate::tf!(
            "命中下载缓存：{}（{:.2} MB）",
            dl_path.display(),
            dl.size as f64 / 1_048_576.0
        ));
    } else {
        log(&crate::tf!(
            "下载完成：{}（{:.2} MB）",
            asset_name,
            dl.size as f64 / 1_048_576.0
        ));
    }
    let meta_len = dl.size;
    if meta_len < 16 * 1024 {
        crate::cache::remove_cached(&dl_path);
        cleanup(&tmp_root);
        return Err(crate::i18n::tr("下载的更新包异常（文件过小）").into());
    }
    let (new_exe, pkg_root, extracted) = if suffix == ".exe" {
        (dl_path.clone(), None, false)
    } else {
        stage("extract");
        let extract_dir = tmp_root.join("extract");
        log(&format!(
            "$ tar.exe -xf \"{}\" -C \"{}\"",
            dl_path.display(),
            extract_dir.display()
        ));
        if let Err(e) = extract_archive(&dl_path, &extract_dir, false) {
            cleanup(&tmp_root);
            return Err(crate::tf!("解压更新包失败：{e}"));
        }
        log(crate::i18n::tr("更新包解压完成，正在查找 ailauncher.exe"));
        let root = find_extracted_root(&extract_dir);
        let Some(exe) = find_named_file(&root, "ailauncher.exe", 0) else {
            cleanup(&tmp_root);
            return Err(crate::i18n::tr("更新包中未找到 ailauncher.exe").into());
        };
        (exe, Some(root), true)
    };
    if std::fs::metadata(&new_exe).map(|m| m.len()).unwrap_or(0) < 128 * 1024 {
        cleanup(&tmp_root);
        return Err(crate::i18n::tr("更新包中的 ailauncher.exe 异常（文件过小）").into());
    }

    stage("install");
    // 替换当前正在运行的 exe：Windows 允许把正在运行的 exe 改名，再把新文件写到原路径。
    // 不留旧版本备份：改成一个临时交换名，新文件就位后立刻删除；进程仍占用则下次启动补删。
    let swap = update_swap_path(current_exe);
    log(&crate::tf!("替换程序：{}", current_exe.display()));
    if let Err(e) = std::fs::rename(current_exe, &swap) {
        cleanup(&tmp_root);
        return Err(crate::tf!("准备替换当前程序失败（可能被其他进程占用）：{e}"));
    }
    if let Err(e) = std::fs::copy(&new_exe, current_exe) {
        let _ = std::fs::rename(&swap, current_exe);
        cleanup(&tmp_root);
        return Err(crate::tf!("写入新版本程序失败：{e}"));
    }
    let swap_left = match std::fs::remove_file(&swap) {
        Ok(()) => false,
        Err(e) => {
            log(&crate::tf!("旧版本文件暂时无法删除（{e}），下次启动自动清理"));
            true
        }
    };
    log(crate::i18n::tr("新版本程序文件已写入"));

    let mut copied_files = Vec::new();
    let mut warnings = Vec::new();
    if let Some(root) = pkg_root {
        // 只同步程序自带资源；不触碰用户的 config/services、data 与设置。
        // 模板（config/schemas）已改为首次启动从 GitHub 拉取、之后手动刷新，不再随更新包分发。
        for rel in ["config/release-notes.json", "config/hardware-db.json", "README.md", "README.zh-CN.md", "LICENSE"] {
            let src = root.join(rel);
            if src.is_file() {
                let dst = install_dir.join(rel);
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::copy(&src, &dst) {
                    Ok(_) => {
                        copied_files.push(rel.to_string());
                        log(&crate::tf!("已同步 {rel}"));
                    }
                    Err(e) => {
                        warnings.push(crate::tf!("同步 {rel} 失败：{e}"));
                        log(&crate::tf!("同步 {rel} 失败：{e}"));
                    }
                }
            }
        }
    }
    let _ = extracted;
    cleanup(&tmp_root);
    log(crate::i18n::tr("已清理临时更新文件"));
    crate::cache::remove_cached(&dl_path);
    log(&crate::tf!("已删除下载缓存：{}", dl_path.display()));
    stage("done");
    log(&crate::tf!("v{} 安装完成", info.latest));
    Ok(SelfUpdateInstallResult {
        version: info.latest.clone(),
        exe_path: current_exe.to_string_lossy().to_string(),
        backup_path: if swap_left { swap.to_string_lossy().to_string() } else { String::new() },
        copied_files,
        warnings,
    })
}

/// 查询 GitHub 上 AILancher 的最新正式 Release，并与当前版本比较。
pub fn check_self_update(settings: &AppSettings, current: &str) -> Result<SelfUpdateInfo, String> {
    let client = HttpClient::new(settings);
    let url = format!("https://api.github.com/repos/{SELF_REPO}/releases/latest");
    let resp = client.github(&url, "application/vnd.github+json", 15_000)?;
    if resp.status == 404 {
        return Err(crate::tf!("GitHub 仓库 {SELF_REPO} 还没有发布 Release"));
    }
    if resp.status == 403 || resp.status == 429 {
        let has_token = settings.github_token.as_deref().map(|t| !t.trim().is_empty()).unwrap_or(false);
        return Err(if has_token {
            crate::tf!("GitHub API 限流或 Token 权限不足（HTTP {}），请稍后重试或检查 GitHub Token", resp.status)
        } else {
            crate::tf!("GitHub API 限流（HTTP {}）：未配置 GitHub Token，匿名访问每小时仅 60 次。请前往「设置 → 网络与启动」填写 Token 后重试", resp.status)
        });
    }
    if !resp.ok() {
        return Err(crate::tf!("GitHub API 返回 HTTP {}", resp.status));
    }
    parse_self_update_json(&resp.text(), current)
}

/// 解析 GitHub `/releases/latest` 响应；独立成纯函数方便离线测试。
pub fn parse_self_update_json(raw: &str, current: &str) -> Result<SelfUpdateInfo, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| crate::tf!("解析 GitHub 响应失败：{e}"))?;
    let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if tag.is_empty() {
        return Err(crate::i18n::tr("GitHub Release 缺少版本号").into());
    }
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    let cur = current.trim().trim_start_matches(['v', 'V']).to_string();
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let name = if name.is_empty() { format!("AILancher {tag}") } else { name };
    let html_url = v.get("html_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let published_at = v.get("published_at").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let notes = v.get("body").and_then(|x| x.as_str()).unwrap_or("").to_string();
    // 优先选择 zip 包，其次独立 exe，供「前往下载」直接打开对应附件。
    let assets = v.get("assets").and_then(|x| x.as_array());
    let pick = assets.and_then(|arr| {
        let find = |ext: &str| {
            arr.iter().find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.to_ascii_lowercase().ends_with(ext))
                    .unwrap_or(false)
            })
        };
        find(".zip").or_else(|| find(".exe")).or_else(|| arr.first())
    });
    let asset_name = pick.and_then(|a| a.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()));
    let asset_url = pick.and_then(|a| a.get("browser_download_url").and_then(|x| x.as_str()).map(|s| s.to_string()));
    let asset_size = pick.and_then(|a| a.get("size").and_then(|x| x.as_i64())).unwrap_or(0);
    let has_update = compare_versions(&latest, &cur) > 0;
    Ok(SelfUpdateInfo {
        current: cur,
        latest,
        tag,
        name,
        html_url,
        published_at,
        notes,
        has_update,
        asset_name,
        asset_url,
        asset_size,
    })
}

#[cfg(test)]
mod self_update_tests {
    use super::*;

    #[test]
    fn parses_latest_release_and_prefers_zip_asset() {
        let raw = r#"{
            "tag_name": "v1.6.10",
            "name": "AILancher v1.6.10",
            "html_url": "https://github.com/zkfpk6/AILancher/releases/tag/v1.6.10",
            "published_at": "2026-12-28T05:00:00Z",
            "body": "release notes",
            "assets": [
                {"name": "AILancher-v1.6.10-win64.exe", "browser_download_url": "https://x/a.exe", "size": 100},
                {"name": "AILancher-v1.6.10-win64.zip", "browser_download_url": "https://x/a.zip", "size": 200}
            ]
        }"#;
        let info = parse_self_update_json(raw, "1.6.9").unwrap();
        assert!(info.has_update);
        assert_eq!(info.latest, "1.6.10");
        assert_eq!(info.current, "1.6.9");
        assert_eq!(info.asset_name.as_deref(), Some("AILancher-v1.6.10-win64.zip"));
        assert_eq!(info.asset_url.as_deref(), Some("https://x/a.zip"));
        assert_eq!(info.asset_size, 200);
        let same = parse_self_update_json(raw, "1.6.10").unwrap();
        assert!(!same.has_update);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_file_with_backup_overwrites_existing_and_keeps_bak() {
        let dir = std::env::temp_dir().join(format!("ail-replace-test-{}", now_unix_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("tool.exe");
        let asset = dir.join("new.bin");
        std::fs::write(&target, b"old-version").unwrap();
        std::fs::write(&asset, b"new-version").unwrap();
        replace_file_with_backup(&asset, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new-version");
        assert_eq!(std::fs::read(dir.join("tool.exe.bak")).unwrap(), b"old-version");
        // 第二次替换：旧 .bak 被新备份覆盖
        std::fs::write(&asset, b"v3").unwrap();
        replace_file_with_backup(&asset, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"v3");
        assert_eq!(std::fs::read(dir.join("tool.exe.bak")).unwrap(), b"new-version");
        // 目标为目录时拒绝替换
        let as_dir = dir.join("adir");
        std::fs::create_dir_all(&as_dir).unwrap();
        assert!(replace_file_with_backup(&asset, &as_dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_check_updates_ui_state_immediately() {
        let paths = AppPaths::from_exe();
        let runner = ServiceRunner::new(paths.clone(), None);
        let mgr = UpdateManager::new(
            paths,
            runner,
            Arc::new(|| AppSettings::default()),
        );
        {
            let mut g = mgr.inner.lock().unwrap();
            g.checking = true;
            g.check_run = CheckRunDto {
                running: true,
                total: 3,
                done: 1,
                items: vec![
                    CheckItemDto { id: "a".into(), status: "ok".into(), ..Default::default() },
                    CheckItemDto { id: "b".into(), status: "checking".into(), ..Default::default() },
                    CheckItemDto { id: "c".into(), status: "pending".into(), ..Default::default() },
                ],
                ..Default::default()
            };
        }
        mgr.cancel_check();
        let cs = mgr.check_state();
        assert!(!cs.running);
        assert!(cs.cancelled);
        assert_eq!(cs.done, 3);
        assert_eq!(cs.items[1].status, "cancelled");
        assert_eq!(cs.items[2].status, "cancelled");
        assert_eq!(cs.items[0].status, "ok");
    }

    #[test]
    fn github_commit_prefixes_are_not_a_newer_version() {
        let full = "221665fb2c9279f22af4684ea2d8c0c331eac1cc";
        let short12 = "221665fb2c92";
        let short7 = "221665f";
        for cur in [full, short12, short7] {
            assert!(releases_equal(Some("github-commits"), cur, short12));
            assert!(!has_update(Some("github-commits"), short12, cur));
        }
        // 不同的提交才提示更新，且其中即使碰巧含数字也不能被版本号比较误判。
        let next12 = "321665fb2c93";
        assert!(!releases_equal(Some("github-commits"), next12, short7));
        assert!(has_update(Some("github-commits"), next12, short7));
        // 普通语义版本仍然按数值比较。
        assert!(has_update(Some("github-release"), "v1.6.6", "1.6.5"));
        assert!(!has_update(Some("github-release"), "v1.6.5", "1.6.5"));
    }

    #[test]
    fn run_command_streams_stdout_to_log_callback() {
        let lines: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let cb = |line: &str| lines.lock().unwrap().push(line.to_string());
        let (code, out) = run_command(
            "cmd.exe",
            &["/D".into(), "/C".into(), "echo STREAM_HELLO_123".into()],
            10_000,
            Some(&cb),
        );
        assert_eq!(code, 0);
        assert!(out.contains("STREAM_HELLO_123"));
        let got = lines.lock().unwrap().clone();
        assert!(
            got.iter().any(|l| l.contains("STREAM_HELLO_123")),
            "streamed lines: {got:?}"
        );
    }

    #[test]
    fn update_progress_keeps_logs_across_phase_changes() {
        let paths = AppPaths::from_exe();
        let runner = ServiceRunner::new(paths.clone(), None);
        let mgr = UpdateManager::new(paths, runner, Arc::new(|| AppSettings::default()));
        mgr.set_download("svc", "download", 512, 1024, 50, "下载中");
        mgr.log_line("svc", "$ tool update --asset a.zip");
        mgr.log_line("svc", "output line");
        mgr.set_prog("svc", "install", -1, "正在应用");
        let p = mgr.progress("svc").unwrap();
        assert_eq!(p.downloaded, 512);
        assert_eq!(p.total, 1024);
        assert_eq!(p.logs.len(), 2);
        assert!(p.logs[0].contains("tool update"));
        assert_eq!(p.phase, "install");
    }

    #[test]
    fn npm_packument_prefers_latest_and_lists_recent_versions() {
        let raw = r#"{
            "dist-tags": {"latest": "0.4.0-rc.1", "next": "0.4.0-rc.1"},
            "description": "DeepSeek Harness",
            "time": {
                "created": "2026-01-01T00:00:00Z",
                "modified": "2026-12-27T00:00:00Z",
                "0.3.0": "2026-10-01T00:00:00Z",
                "0.4.0-rc.1": "2026-12-26T16:00:00Z"
            }
        }"#;
        let spec = UpdateSpec {
            kind: "npm".into(),
            package: Some("@deepseek-ai/dsh".into()),
            install_type: Some("command".into()),
            ..Default::default()
        };
        let list = parse_npm_packument(raw, &spec).unwrap();
        assert_eq!(list[0].version, "0.4.0-rc.1");
        assert_eq!(list[0].date.as_deref(), Some("2026-12-26"));
        assert!(list[0].installable);
        assert!(list.iter().any(|r| r.version == "0.3.0"));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn file_current_version_reads_text_and_applies_regex() {
        let dir = std::env::temp_dir().join(format!("ail-file-ver-{}", now_unix_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let ver_file = dir.join("comfyui_version.py");
        std::fs::write(&ver_file, "__version__ = \"0.50.0\"\n").unwrap();
        let def = ServiceDef {
            id: "comfyui".into(),
            name: "ComfyUI".into(),
            update: Some(UpdateSpec {
                kind: "github-release".into(),
                repo: Some("Comfy-Org/ComfyUI".into()),
                current_type: "file".into(),
                current_path: Some(ver_file.to_string_lossy().to_string()),
                current_regex: Some(r#"__version__\s*=\s*["']([^"']+)["']"#.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let paths = AppPaths::from_exe();
        let runner = ServiceRunner::new(paths.clone(), None);
        let mgr = UpdateManager::new(paths, runner, Arc::new(|| AppSettings::default()));
        assert_eq!(mgr.detect_current(&def).as_deref(), Some("0.50.0"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}




#[cfg(test)]
mod cache_and_dir_fallback_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn effective_install_dir_falls_back_to_current_path_parent() {
        let dir = std::env::temp_dir().join(format!("ail-alma-dir-{}", now_unix_ms()));
        let exe = dir.join("app").join("Alma.exe");
        let def = ServiceDef {
            id: "alma".into(),
            name: "Alma".into(),
            processes: vec![ProcSpec { exe: exe.to_string_lossy().to_string(), ..Default::default() }],
            update: Some(UpdateSpec {
                kind: "feed".into(),
                install_type: Some("zip".into()),
                current_type: "exe".into(),
                current_path: Some(exe.to_string_lossy().to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let spec = def.update.as_ref().unwrap();
        let (resolved, fallback) = effective_install_dir(spec, &def);
        assert!(fallback);
        assert_eq!(PathBuf::from(&resolved), exe.parent().unwrap().to_path_buf());

        // 单文件更新同理从 currentPath 回退。
        let mut spec_file = spec.clone();
        spec_file.install_type = Some("file".into());
        let (file, fb) = effective_install_file(&spec_file, &def);
        assert!(fb);
        assert_eq!(PathBuf::from(file), exe);
    }

    #[test]
    fn service_zip_update_uses_dir_fallback_download_cache_and_deletes_cache_on_success() {
        let base = std::env::temp_dir().join(format!("ail-alma-upd-{}", now_unix_ms()));
        let install_dir = base.join("install").join("app");
        std::fs::create_dir_all(&install_dir).unwrap();
        let exe_path = install_dir.join("Alma.exe");
        std::fs::write(&exe_path, b"old-exe").unwrap();

        let stage = base.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("Alma.exe"), b"new-exe-from-update").unwrap();
        std::fs::write(stage.join("version.txt"), b"2.0.0").unwrap();
        let zip = base.join("Alma-2.0.0-win-x64.zip");
        let out = Command::new("tar")
            .args(["-a", "-cf"])
            .arg(&zip)
            .arg("-C")
            .arg(&stage)
            .args(["Alma.exe", "version.txt"])
            .output()
            .expect("tar");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let zip_bytes = std::fs::read(&zip).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_c = std::sync::Arc::clone(&hits);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stop_c = std::sync::Arc::clone(&stop);
        let payload = zip_bytes.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !stop_c.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                hits_c.fetch_add(1, Ordering::Relaxed);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            }
        });

        let paths = AppPaths::with_dir(base.join("appdata"));
        let def = ServiceDef {
            id: "alma".into(),
            name: "Alma".into(),
            processes: vec![ProcSpec {
                exe: exe_path.to_string_lossy().to_string(),
                ..Default::default()
            }],
            update: Some(UpdateSpec {
                kind: "feed".into(),
                install_type: Some("zip".into()),
                current_type: "exe".into(),
                current_path: Some(exe_path.to_string_lossy().to_string()),
                // 与线上老实例一致：没有 toDir。
                ..Default::default()
            }),
            ..Default::default()
        };
        let runner = ServiceRunner::new(paths.clone(), None);
        let mut settings = AppSettings::default();
        settings.proxy_mode = "direct".into();
        let mgr = Arc::new(UpdateManager::new(paths.clone(), runner, Arc::new(move || settings.clone())));
        {
            let mut g = mgr.inner.lock().unwrap();
            g.defs.push(def.clone());
            let mut st = UpdateStateDto { id: "alma".into(), current: Some("1.0.0".into()), ..Default::default() };
            st.releases.push(UpdateReleaseDto {
                tag: "v2.0.0".into(),
                version: "2.0.0".into(),
                installable: true,
                asset_name: Some("Alma-2.0.0-win-x64.zip".into()),
                asset_url: Some(format!("http://127.0.0.1:{port}/Alma-2.0.0-win-x64.zip")),
                asset_size: zip_bytes.len() as i64,
                ..Default::default()
            });
            g.states.insert("alma".into(), st);
        }
        let cancel = AtomicBool::new(false);
        let (ok, msg) = mgr.do_install("alma", None, &cancel);
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        assert!(ok, "update failed: {msg}");
        assert_eq!(std::fs::read(&exe_path).unwrap(), b"new-exe-from-update");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        let prog = mgr.progress("alma").unwrap();
        assert!(prog.logs.iter().any(|l| l.contains("自动使用")), "logs: {:?}", prog.logs);
        assert!(prog.logs.iter().any(|l| l.contains("已删除下载缓存")), "logs: {:?}", prog.logs);
        let leftovers: Vec<PathBuf> = std::fs::read_dir(crate::cache::downloads_dir(paths.exe_dir()))
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "successful update must delete cache: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
