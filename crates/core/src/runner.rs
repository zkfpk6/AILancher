//! 服务运行器（对应现役 `ServiceRunner.cs`）。
//!
//! - 每个服务启动时建一个 Job Object（`KILL_ON_JOB_CLOSE`），停止时整棵树一起结束；
//! - stdout / stderr 逐行读入内存环形缓冲（上限 5000 行）并同步写入 `logs/{id}-{时间戳}.log`；
//! - 状态机 `Stopped / Starting / Running / Stopping / Error`，由内部轮询线程每 1.5s 推进；
//! - 状态判定：none = 任一子进程存活；port = 端口可连（可选命令行匹配）；process = 进程名在运行。

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::command::{self, BuiltCommand};
use crate::models::{OverridesFile, ServiceDef, StatusSpec};
use crate::paths::AppPaths;
use crate::proc;
use crate::sys;

const LOG_RING_MAX: usize = 5000;
/// 端口型服务启动宽限期：启动器（bat/cmd）可能先退出，真正的服务进程随后才监听端口。
const PORT_START_GRACE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Error,
}

impl SvcState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SvcState::Stopped => "stopped",
            SvcState::Starting => "starting",
            SvcState::Running => "running",
            SvcState::Stopping => "stopping",
            SvcState::Error => "error",
        }
    }
}

/// 给界面用的服务状态快照。
#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub id: String,
    pub state: SvcState,
    pub message: Option<String>,
    pub pids: Vec<u32>,
    pub uptime_secs: u64,
    pub log_path: Option<String>,
}

/// 一行日志（供界面增量订阅）。
#[derive(Debug, Clone)]
pub struct LogEvent {
    pub id: String,
    pub line: String,
}

struct LogSink {
    id: String,
    ring: VecDeque<String>,
    /// 累计写入行数（单调递增，界面用它做增量游标）。
    total: usize,
    file: Option<File>,
    tx: Option<Sender<LogEvent>>,
}

impl LogSink {
    fn push(&mut self, line: String) {
        if self.ring.len() >= LOG_RING_MAX {
            self.ring.pop_front();
        }
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(LogEvent { id: self.id.clone(), line: line.clone() });
        }
        self.ring.push_back(line);
        self.total += 1;
    }
}

struct Job(sys::HANDLE);

// Job Object 句柄只是内核句柄，跟随所属服务条目在锁内使用，跨线程移动是安全的。
unsafe impl Send for Job {}

impl Job {
    fn new() -> Option<Self> {
        let h = unsafe { sys::CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if h.is_null() {
            return None;
        }
        let mut info = sys::JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.basic_limit_information.limit_flags = sys::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            sys::SetInformationJobObject(
                h,
                sys::JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<sys::JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
        };
        if !ok {
            unsafe {
                sys::CloseHandle(h);
            }
            return None;
        }
        Some(Job(h))
    }

    fn assign(&self, child: &Child) -> bool {
        unsafe { sys::AssignProcessToJobObject(self.0, child.as_raw_handle() as sys::HANDLE) != 0 }
    }

    fn terminate(&self) {
        unsafe {
            sys::TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            sys::CloseHandle(self.0);
        }
    }
}

struct ProcHandle {
    child: Child,
    pid: u32,
    tag: String,
}

struct Entry {
    def: ServiceDef,
    state: SvcState,
    message: Option<String>,
    procs: Vec<ProcHandle>,
    job: Option<Job>,
    sink: Arc<Mutex<LogSink>>,
    log_path: Option<PathBuf>,
    started: Option<Instant>,
    /// 端口已被外部进程占用时标记为「已在运行」，此时没有自己的子进程。
    adopted: bool,
    /// 端口型服务在启动/运行期间观测到的监听进程 PID。
    /// 用于启动器先退出后仍能识别实际服务进程，并在停止时结束它。
    port_pids: Vec<u32>,
}

impl Entry {
    fn new(def: ServiceDef, tx: Option<Sender<LogEvent>>) -> Self {
        let sink = LogSink {
            id: def.id.clone(),
            ring: VecDeque::new(),
            total: 0,
            file: None,
            tx,
        };
        Self {
            def,
            state: SvcState::Stopped,
            message: None,
            procs: Vec::new(),
            job: None,
            sink: Arc::new(Mutex::new(sink)),
            log_path: None,
            started: None,
            adopted: false,
            port_pids: Vec::new(),
        }
    }

    fn reset_log(&mut self, paths: &AppPaths, id: &str) {
        {
            let mut sink = self.sink.lock().unwrap();
            sink.ring.clear();
            sink.total = 0;
            sink.file = None;
        }
        let _ = fs::create_dir_all(paths.log_dir());
        let path = paths
            .log_dir()
            .join(format!("{id}-{}.log", sys::stamp_compact()));
        if let Ok(f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
            self.sink.lock().unwrap().file = Some(f);
            self.log_path = Some(path);
        }
    }

    fn close_log(&mut self) {
        self.sink.lock().unwrap().file = None;
    }

    fn log(&self, line: impl Into<String>) {
        self.sink.lock().unwrap().push(line.into());
    }
}

struct Inner {
    defs: Vec<ServiceDef>,
    overrides: OverridesFile,
    entries: BTreeMap<String, Entry>,
}

pub struct ServiceRunner {
    paths: AppPaths,
    inner: Mutex<Inner>,
    log_tx: Option<Sender<LogEvent>>,
}

impl ServiceRunner {
    pub fn new(paths: AppPaths, log_tx: Option<Sender<LogEvent>>) -> Arc<Self> {
        Arc::new(Self {
            paths,
            inner: Mutex::new(Inner {
                defs: Vec::new(),
                overrides: OverridesFile::default(),
                entries: BTreeMap::new(),
            }),
            log_tx,
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn set_overrides(&self, ov: OverridesFile) {
        self.inner.lock().unwrap().overrides = ov;
    }

    /// 热刷新定义：运行中的服务保留进程与日志。
    pub fn sync_defs(&self, defs: Vec<ServiceDef>) {
        let mut guard = self.inner.lock().unwrap();
        let Inner { defs: store, entries, .. } = &mut *guard;
        *store = defs;
        let ids: Vec<String> = store.iter().map(|d| d.id.to_lowercase()).collect();
        for d in store.iter() {
            let key = d.id.to_lowercase();
            match entries.get_mut(&key) {
                Some(e) => e.def = d.clone(),
                None => {
                    entries.insert(key, Entry::new(d.clone(), self.log_tx.clone()));
                }
            }
        }
        let gone: Vec<String> = entries
            .keys()
            .filter(|k| !ids.contains(k))
            .cloned()
            .collect();
        for k in gone {
            let busy = entries
                .get(&k)
                .map(|e| {
                    matches!(
                        e.state,
                        SvcState::Starting | SvcState::Running | SvcState::Stopping
                    )
                })
                .unwrap_or(false);
            if !busy {
                entries.remove(&k);
            }
        }
    }

    pub fn defs(&self) -> Vec<ServiceDef> {
        self.inner.lock().unwrap().defs.clone()
    }

    pub fn def(&self, id: &str) -> Option<ServiceDef> {
        self.inner
            .lock()
            .unwrap()
            .defs
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(id))
            .cloned()
    }

    pub fn start(&self, id: &str) -> Result<(), String> {
        let key = id.to_lowercase();
        let (cmds, wait_port) = {
            let mut guard = self.inner.lock().unwrap();
            let overrides = guard.overrides.clone();
            let def = guard
                .defs
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(id))
                .cloned()
                .ok_or_else(|| crate::tf!("未找到服务 {id}"))?;

            if !guard.entries.contains_key(&key) {
                guard
                    .entries
                    .insert(key.clone(), Entry::new(def.clone(), self.log_tx.clone()));
            }
            let entry = guard.entries.get_mut(&key).unwrap();
            entry.def = def.clone();

            if entry.state == SvcState::Starting {
                return Err(crate::i18n::tr("正在启动，请稍候").into());
            }
            if entry.state == SvcState::Stopping {
                return Err(crate::i18n::tr("正在停止，请稍候再启动").into());
            }
            let alive = entry
                .procs
                .iter_mut()
                .any(|p| matches!(p.child.try_wait(), Ok(None)));
            if alive {
                entry.state = SvcState::Running;
                entry.message = None;
                return Ok(());
            }

            // 端口已被占用（且命令行匹配）→ 视为已在运行，不重复拉起。
            if let Some(st) = def.status.as_ref() {
                if st.kind == "port"
                    && st.port > 0
                    && proc::is_port_listening(st.port as u16)
                    && self.cmd_match_ok(&def, st)
                {
                    entry.state = SvcState::Running;
                    entry.adopted = true;
                    entry.port_pids = proc::port_owner_pids(st.port as u16);
                    entry.message = Some(crate::i18n::tr("端口已被占用，视为已在运行").into());
                    entry.started = Some(Instant::now());
                    entry.log(crate::i18n::tr("[已在运行] 端口已被占用，未重复启动"));
                    return Ok(());
                }
            }

            entry.reset_log(&self.paths, &def.id);
            // 端口占着但占用者不是本服务（命令行不匹配）→ 立刻点名，别再拉起来等 15 秒。
            if let Some(st) = def.status.as_ref() {
                if st.kind == "port" && st.port > 0 && !proc::is_port_bindable(st.port as u16) {
                    let owner = proc::port_owner_label(st.port as u16)
                        .unwrap_or_else(|| crate::i18n::tr("其它进程").to_string());
                    let msg = crate::tf!(
                        "端口 {} 已被占用：{}。请先关闭该程序，或在「编辑参数」里换一个端口再启动。",
                        st.port,
                        owner
                    );
                    entry.state = SvcState::Error;
                    entry.message = Some(msg.clone());
                    entry.log(&crate::tf!("[端口冲突] {}", msg));
                    entry.close_log();
                    return Err(msg);
                }
            }
            entry.state = SvcState::Starting;
            entry.message = None;
            entry.adopted = false;
            entry.port_pids.clear();
            entry.started = Some(Instant::now());
            entry.job = Job::new();

            let mut cmds = Vec::with_capacity(def.processes.len());
            let web_ov = overrides.service(&def.id);
            if let Err(e) = crate::web::apply_config(&def, web_ov) {
                entry.log(&crate::tf!("[配置] Web 地址/端口同步失败：{e}"));
            }
            for i in 0..def.processes.len() {
                let c = if i == 0 {
                    command::build(&def, web_ov)
                } else {
                    command::build_secondary(&def, i, web_ov)
                };
                cmds.push(c);
            }
            let Some(first) = cmds.first() else {
                entry.state = SvcState::Error;
                entry.message = Some(crate::i18n::tr("服务定义里没有进程").into());
                return Err(crate::i18n::tr("服务定义里没有进程").into());
            };
            if let Err(e) = self.launch(entry, first, "") {
                entry.state = SvcState::Error;
                entry.message = Some(e.clone());
                entry.close_log();
                return Err(e);
            }
            let wait_port = def
                .status
                .as_ref()
                .filter(|s| s.kind == "port" && s.port > 0)
                .map(|s| s.port as u16);
            (cmds, wait_port)
        };

        // 多进程：等主端口就绪（最多 15s）；若主进程提前退出则立刻停止等待并跳过附加进程，
        // 避免明明启动失败还要白等满 15s 再拉起一个失去后端的网关进程。
        if cmds.len() > 1 {
            let ready = match wait_port {
                Some(port) => wait_for_port_while(port, Duration::from_secs(15), || self.primary_alive(&key)),
                None => false,
            };
            if !ready && self.primary_alive(&key) {
                thread::sleep(Duration::from_millis(1200));
            }
            if self.primary_alive(&key) {
                let mut guard = self.inner.lock().unwrap();
                if let Some(entry) = guard.entries.get_mut(&key) {
                    if entry.state == SvcState::Starting {
                        for (i, c) in cmds.iter().enumerate().skip(1) {
                            let tag = format!("#{} ", i + 1);
                            if let Err(e) = self.launch(entry, c, &tag) {
                                entry.message = Some(e);
                                break;
                            }
                        }
                    }
                }
            } else {
                let mut guard = self.inner.lock().unwrap();
                if let Some(entry) = guard.entries.get_mut(&key) {
                    if entry.state == SvcState::Starting {
                        entry.message = Some(crate::i18n::tr("主进程已退出，未启动附加进程").into());
                        entry.log(crate::i18n::tr("[主进程已退出] 跳过附加进程启动"));
                    }
                }
            }
        }
        Ok(())
    }

    /// 主进程是否仍在运行（用于多进程启动时等待端口的提前退出判定）。
    fn primary_alive(&self, key: &str) -> bool {
        let mut guard = self.inner.lock().unwrap();
        let Some(entry) = guard.entries.get_mut(key) else {
            return false;
        };
        entry
            .procs
            .first_mut()
            .map(|p| matches!(p.child.try_wait(), Ok(None)))
            .unwrap_or(false)
    }

    fn launch(&self, entry: &mut Entry, cmd: &BuiltCommand, tag: &str) -> Result<(), String> {
        let cwd = cmd
            .cwd
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.paths.exe_dir().to_path_buf());

        let mut c = if cmd.shell {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&cmd.exe).args(&cmd.args);
            c
        } else {
            let mut c = Command::new(&cmd.exe);
            c.args(&cmd.args);
            c
        };
        c.current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(sys::CREATE_NO_WINDOW);
        for (k, v) in &cmd.env {
            c.env(k, v);
        }

        let mut child = c
            .spawn()
            .map_err(|e| crate::tf!("启动失败：{}（{e}）", cmd.exe))?;
        if let Some(job) = entry.job.as_ref() {
            job.assign(&child);
        }
        let pid = child.id();
        if let Some(out) = child.stdout.take() {
            pump(out, entry.sink.clone(), tag.to_string());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, entry.sink.clone(), tag.to_string());
        }

        entry.log(crate::tf!("{tag}[启动] {}", cmd.display()));
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "PORT", "DATA_DIR"] {
            if let Some(v) = cmd.env.get(key) {
                entry.log(format!("{tag}[env] {key}={v}"));
            }
        }
        entry.procs.push(ProcHandle {
            child,
            pid,
            tag: tag.to_string(),
        });
        Ok(())
    }

    pub fn stop(&self, id: &str) -> Result<(), String> {
        let key = id.to_lowercase();
        let (port, def, tracked_port_pids, was_adopted) = {
            let mut guard = self.inner.lock().unwrap();
            let entry = guard
                .entries
                .get_mut(&key)
                .ok_or_else(|| crate::tf!("未找到服务 {id}"))?;
            entry.state = SvcState::Stopping;
            if let Some(job) = entry.job.as_ref() {
                job.terminate();
            }
            for p in entry.procs.iter_mut() {
                let _ = p.child.kill();
            }
            for p in entry.procs.iter_mut() {
                let _ = p.child.wait();
            }
            entry.procs.clear();
            let port = entry
                .def
                .status
                .as_ref()
                .filter(|s| s.kind == "port" && s.port > 0)
                .map(|s| s.port as u16);
            (port, entry.def.clone(), entry.port_pids.clone(), entry.adopted)
        };

        // 端口型：结束仍占用端口、且属于本服务的残留进程。
        // 归属判定：镜像名/cmdMatch 匹配，或者本次由启动器拉起后观测到的监听 PID
        // （winstart.bat 这类启动器会先退出，不能只靠子进程或镜像名判断）。
        // 端口被其他软件占用时绝不能误杀对方，只在状态里提示并记录 PID。
        let mut foreign_port_owner = false;
        let mut killed_logs: Vec<String> = Vec::new();
        let mut foreign_owners: Vec<(u32, String)> = Vec::new();
        if let Some(port) = port {
            for _ in 0..12 {
                let owners = proc::port_owner_pids(port);
                if owners.is_empty() {
                    break;
                }
                let mut killed_any = false;
                for pid in owners {
                    let owned = pid_owned_by_def(&def, pid)
                        || (!was_adopted && tracked_port_pids.contains(&pid));
                    if owned {
                        let image = proc::process_image(pid).unwrap_or_default();
                        let short = image.rsplit('\\').next().unwrap_or(&image).to_string();
                        proc::kill_pid(pid);
                        killed_logs.push(crate::tf!(
                            "[停止] 结束端口占用进程 PID={pid} {short}"
                        ));
                        killed_any = true;
                    } else {
                        foreign_port_owner = true;
                        let image = proc::process_image(pid).unwrap_or_default();
                        let short = image.rsplit('\\').next().unwrap_or(&image).to_string();
                        if !foreign_owners.iter().any(|(p, _)| *p == pid) {
                            foreign_owners.push((pid, short));
                        }
                    }
                }
                if !killed_any {
                    break;
                }
                thread::sleep(Duration::from_millis(250));
            }
        }

        let mut guard = self.inner.lock().unwrap();
        if let Some(entry) = guard.entries.get_mut(&key) {
            entry.job = None;
            entry.state = SvcState::Stopped;
            entry.adopted = false;
            entry.started = None;
            entry.port_pids.clear();
            if killed_logs.is_empty() && !tracked_port_pids.is_empty() {
                for pid in &tracked_port_pids {
                    killed_logs.push(crate::tf!(
                        "[停止] 结束端口监听进程 PID={pid}"
                    ));
                }
            }
            for line in killed_logs {
                entry.log(line);
            }
            if foreign_port_owner && port.map(proc::is_port_listening).unwrap_or(false) {
                for (pid, short) in foreign_owners {
                    entry.log(crate::tf!(
                        "[停止] 端口仍被其他进程占用 PID={pid} {short}，未结束该进程"
                    ));
                }
                entry.message = Some(crate::i18n::tr("端口仍被其他进程占用，未结束该进程").into());
                entry.log(crate::i18n::tr("[已停止] 端口仍被其他进程占用，未结束该进程"));
            } else {
                entry.message = None;
                entry.log(crate::i18n::tr("[已停止]"));
            }
            entry.close_log();
        }
        Ok(())
    }

    pub fn restart(&self, id: &str) -> Result<(), String> {
        let _ = self.stop(id);
        self.start(id)
    }

    pub fn stop_all(&self) {
        let ids: Vec<String> = {
            let guard = self.inner.lock().unwrap();
            guard
                .entries
                .iter()
                .filter(|(_, e)| {
                    matches!(
                        e.state,
                        SvcState::Starting | SvcState::Running | SvcState::Stopping
                    )
                })
                .map(|(k, _)| k.clone())
                .collect()
        };
        for id in ids {
            let _ = self.stop(&id);
        }
    }

    /// 推进状态机（每 1.5s 调一次）。
    pub fn poll(&self) {
        let names: Vec<String> = proc::enum_processes()
            .into_iter()
            .map(|(_, _, n)| n.to_lowercase())
            .collect();
        let mut guard = self.inner.lock().unwrap();
        for entry in guard.entries.values_mut() {
            if !matches!(entry.state, SvcState::Starting | SvcState::Running) {
                continue;
            }

            // 回收已退出的子进程并记录退出码
            let mut alive = false;
            let mut primary_code: Option<i32> = None;
            {
                let Entry { procs, sink, .. } = entry;
                let mut idx = 0usize;
                procs.retain_mut(|p| {
                    let keep = match p.child.try_wait() {
                        Ok(Some(status)) => {
                            let code = status.code().unwrap_or(-1);
                            sink.lock().unwrap().push(crate::tf!(
                                "{}[进程退出] code={code}",
                                p.tag
                            ));
                            if idx == 0 {
                                primary_code = Some(code);
                            }
                            false
                        }
                        Ok(None) => {
                            alive = true;
                            true
                        }
                        Err(_) => true,
                    };
                    idx += 1;
                    keep
                });
            }

            let port_mode = entry
                .def
                .status
                .as_ref()
                .filter(|s| s.kind == "port" && s.port > 0)
                .map(|s| s.port as u16);
            let detected = match entry.def.status.as_ref() {
                None => alive,
                Some(st) => match st.kind.as_str() {
                    "none" => alive,
                    "port" => {
                        st.port > 0
                            && proc::is_port_listening(st.port as u16)
                            && self.cmd_match_ok(&entry.def, st)
                    }
                    "process" => {
                        let want = st
                            .process_name
                            .clone()
                            .unwrap_or_default()
                            .to_lowercase();
                        let want = want.trim_end_matches(".exe").to_string();
                        let by_name = !want.is_empty()
                            && names
                                .iter()
                                .any(|n| n.trim_end_matches(".exe") == want);
                        by_name || alive
                    }
                    _ => alive,
                },
            };

            // 记录端口型服务实际监听进程（winstart.bat 等启动器退出后，eqmx 仍在监听）。
            if let Some(port) = port_mode {
                if detected {
                    let mut newly = Vec::new();
                    for pid in proc::port_owner_pids(port) {
                        if !entry.port_pids.contains(&pid) {
                            entry.port_pids.push(pid);
                            let image = proc::process_image(pid).unwrap_or_default();
                            let short = image.rsplit('\\').next().unwrap_or(&image).to_string();
                            newly.push((pid, short));
                        }
                    }
                    for (pid, short) in newly {
                        entry.log(crate::tf!(
                            "[运行] 端口 {port} 由 PID={pid} {short} 监听"
                        ));
                    }
                }
            }

            match entry.state {
                SvcState::Starting => {
                    if port_mode.is_some() {
                        // 端口型：启动器（bat/cmd）退出不代表服务失败，以端口监听为准；
                        // 启动器已退出时保留宽限期，等待实际服务进程完成端口绑定。
                        if detected {
                            entry.state = SvcState::Running;
                            entry.message = None;
                        } else if entry
                            .started
                            .map(|t| {
                                // 进程还活着时放宽端口等待（首次 uvx/uv sync 拉依赖可能超过 20 秒），
                                // 进程已退出则仍按短宽限判定。
                                let limit = if alive { Duration::from_secs(240) } else { PORT_START_GRACE };
                                t.elapsed() >= limit
                            })
                            .unwrap_or(true)
                        {
                            entry.port_pids.clear();
                            if let Some(code) = primary_code.filter(|c| *c != 0) {
                                entry.state = SvcState::Error;
                                entry.message = Some(crate::tf!("进程退出，code={code}"));
                            } else {
                                entry.state = SvcState::Stopped;
                                entry.message =
                                    Some(crate::i18n::tr("启动超时：端口未监听").into());
                                entry.log(crate::i18n::tr("[已停止] 启动超时：端口未监听"));
                            }
                            entry.started = None;
                            entry.close_log();
                        }
                    } else if !alive {
                        match primary_code {
                            Some(code) if code != 0 => {
                                entry.state = SvcState::Error;
                                entry.message = Some(crate::tf!("进程退出，code={code}"));
                            }
                            _ => {
                                entry.state = SvcState::Stopped;
                                entry.message = None;
                            }
                        }
                        entry.started = None;
                        entry.close_log();
                    } else if detected {
                        entry.state = SvcState::Running;
                        entry.message = None;
                    }
                }
                SvcState::Running => {
                    if !detected {
                        entry.state = SvcState::Stopped;
                        entry.adopted = false;
                        entry.started = None;
                        entry.message = None;
                        entry.port_pids.clear();
                        entry.log(crate::i18n::tr("[已停止] 未检测到运行状态"));
                        entry.close_log();
                    }
                }
                _ => {}
            }
        }
    }

    fn cmd_match_ok(&self, def: &ServiceDef, st: &StatusSpec) -> bool {
        let Some(pat) = st.cmd_match.as_deref().filter(|s| !s.is_empty()) else {
            return true;
        };
        let pat = pat.to_lowercase();
        if def
            .processes
            .iter()
            .any(|p| p.exe.to_lowercase().contains(&pat))
        {
            return true;
        }
        let owners = proc::port_owner_pids(st.port as u16);
        if owners.is_empty() {
            // 查不到占用者时不误判为「没在跑」。
            return true;
        }
        owners.iter().any(|&pid| {
            proc::process_image(pid)
                .map(|p| p.to_lowercase().contains(&pat))
                .unwrap_or(false)
        })
    }

    pub fn statuses(&self) -> Vec<ServiceStatus> {
        let guard = self.inner.lock().unwrap();
        guard
            .defs
            .iter()
            .map(|d| {
                let e = guard.entries.get(&d.id.to_lowercase());
                ServiceStatus {
                    id: d.id.clone(),
                    state: e.map(|x| x.state).unwrap_or(SvcState::Stopped),
                    message: e.and_then(|x| x.message.clone()),
                    pids: e
                        .map(|x| {
                            let mut v: Vec<u32> = x.procs.iter().map(|p| p.pid).collect();
                            for pid in &x.port_pids {
                                if !v.contains(pid) {
                                    v.push(*pid);
                                }
                            }
                            v
                        })
                        .unwrap_or_default(),
                    uptime_secs: e
                        .and_then(|x| x.started)
                        .map(|t| t.elapsed().as_secs())
                        .unwrap_or(0),
                    log_path: e
                        .and_then(|x| x.log_path.as_ref())
                        .map(|p| p.to_string_lossy().to_string()),
                }
            })
            .collect()
    }

    pub fn state(&self, id: &str) -> SvcState {
        self.inner
            .lock()
            .unwrap()
            .entries
            .get(&id.to_lowercase())
            .map(|e| e.state)
            .unwrap_or(SvcState::Stopped)
    }

    /// 增量取日志：`from` 是上次拿到的累计行数。返回 `(当前累计行数, 新增行)`。
    pub fn logs(&self, id: &str, from: usize) -> (usize, Vec<String>) {
        let guard = self.inner.lock().unwrap();
        let Some(e) = guard.entries.get(&id.to_lowercase()) else {
            return (0, Vec::new());
        };
        let sink = e.sink.lock().unwrap();
        let total = sink.total;
        let first_abs = total - sink.ring.len();
        let start = from.max(first_abs) - first_abs;
        (total, sink.ring.iter().skip(start).cloned().collect())
    }

    pub fn clear_logs(&self, id: &str) {
        let guard = self.inner.lock().unwrap();
        if let Some(e) = guard.entries.get(&id.to_lowercase()) {
            let mut sink = e.sink.lock().unwrap();
            sink.ring.clear();
            sink.total = 0;
        }
    }

    /// 运行中服务的 `(服务 id, 直接子进程 pid)`，供监控按进程树归集资源。
    pub fn service_pids(&self) -> Vec<(String, Vec<u32>)> {
        let guard = self.inner.lock().unwrap();
        guard
            .entries
            .values()
            .filter(|e| {
                matches!(e.state, SvcState::Starting | SvcState::Running) && !e.procs.is_empty()
            })
            .map(|e| (e.def.id.clone(), e.procs.iter().map(|p| p.pid).collect()))
            .collect()
    }

    pub fn spawn_poller(self: &Arc<Self>) {
        let this = self.clone();
        let _ = thread::Builder::new()
            .name("ail-runner-poll".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(800));
                loop {
                    this.poll();
                    thread::sleep(Duration::from_millis(1500));
                }
            });
    }
}

/// 占用端口的 PID 是否属于本服务定义（按镜像文件名或 cmdMatch 判断）。
fn pid_owned_by_def(def: &ServiceDef, pid: u32) -> bool {
    let Some(image) = proc::process_image(pid) else { return false };
    let image = image.trim().replace('/', "\\").to_lowercase();
    let image_base = image.rsplit('\\').next().unwrap_or(&image).to_string();
    if image_base.is_empty() {
        return false;
    }
    for p in &def.processes {
        let exe = p.exe.trim().replace('/', "\\").to_lowercase();
        if exe.is_empty() {
            continue;
        }
        let base = exe.rsplit('\\').next().unwrap_or(&exe);
        if base == image_base || exe == image {
            return true;
        }
    }
    if let Some(st) = def.status.as_ref() {
        if st.kind == "port" {
            if let Some(pat) = st.cmd_match.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if image.contains(&pat.to_lowercase()) || image_base.contains(&pat.to_lowercase()) {
                    return true;
                }
            }
        }
    }
    false
}

fn wait_for_port_while(port: u16, max: Duration, alive: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < max {
        if proc::is_port_listening(port) {
            return true;
        }
        if !alive() {
            return false;
        }
        thread::sleep(Duration::from_millis(300));
    }
    false
}


/// 解码 Windows 控制台子进程输出：优先 UTF-8（现代 CLI），失败回退系统 ANSI 代码页（中文 Windows 即 GBK/CP936）。
pub fn decode_console_bytes(bytes: &[u8]) -> String {
    let slice = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
    if let Ok(s) = std::str::from_utf8(slice) {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                flags: u32,
                multi_byte_str: *const u8,
                cb_multi_byte: i32,
                wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        unsafe {
            let cp_acp: u32 = 0;
            let n = MultiByteToWideChar(cp_acp, 0, slice.as_ptr(), slice.len() as i32, std::ptr::null_mut(), 0);
            if n > 0 {
                let mut wide = vec![0u16; n as usize];
                let n2 = MultiByteToWideChar(cp_acp, 0, slice.as_ptr(), slice.len() as i32, wide.as_mut_ptr(), n);
                if n2 > 0 {
                    return String::from_utf16_lossy(&wide[..n2 as usize]);
                }
            }
        }
    }
    String::from_utf8_lossy(slice).to_string()
}

fn pump<R: Read + Send + 'static>(reader: R, sink: Arc<Mutex<LogSink>>, prefix: String) {
    let _ = thread::Builder::new()
        .name("ail-log-pump".into())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut buf: Vec<u8> = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        let line = decode_console_bytes(&buf)
                            .trim_end_matches(['\r', '\n'])
                            .to_string();
                        sink.lock().unwrap().push(format!("{prefix}{line}"));
                    }
                    Err(_) => break,
                }
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn gbk_console_output_decodes_via_acp() {
        // "正在 Ping" 的 GBK 编码片段测试：Ping 前后的 GBK 汉字字节序列
        let gbk = [0xD5u8, 0xFD, 0xD4, 0xDA]; // "正在"
        let out = super::decode_console_bytes(&gbk);
        assert_eq!(out, "正在");
        // UTF-8 直通不破坏
        assert_eq!(super::decode_console_bytes("正在 Ping 127.0.0.1".as_bytes()), "正在 Ping 127.0.0.1");
    }
}

