//! 资源监控采样器（对应现役 `MonitorService.cs`）。
//!
//! 数据来源（与现役一致，零子进程、零 WMI）：
//! - CPU 总占用 → `GetSystemTimes` 差值；物理核心数 → `GetLogicalProcessorInformation`；
//! - 物理内存 → `GlobalMemoryStatusEx`；
//! - 显卡利用率 / 显存 / 温度 / 功耗 → NVML（`nvml.dll` 动态加载）；
//! - 显卡专用显存 / 共享显存 / 3D 占用（整体与每进程）→ 常驻 PDH 查询：
//!   `\GPU Adapter Memory(*)`、`\GPU Process Memory(*)`、`\GPU Engine(*)`（只取 `engtype_3d`）；
//! - 磁盘活动时间与读写速率 → PDH `\PhysicalDisk(*)`；容量 → `GetDiskFreeSpaceExW`；
//! - 网络速率 → PDH `\Network Interface(*)`（排除 Loopback）；
//! - 进程 CPU / 内存 / 磁盘 IO → `GetProcessTimes` / `GetProcessMemoryInfo` / `GetProcessIoCounters`；
//! - 服务资源 → 运行器给出的子进程 pid，沿进程树展开后求和。
//!
//! 温度来源见 [`crate::temps`]，每进程网速见 [`crate::netproc`]，采样历史见 [`crate::history`]。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::history::SampleHistoryStore;
use crate::netproc::NetProc;
use crate::nvml::Nvml;
use crate::pdh::{PdhCounter, PdhQuery};
use crate::proc;
use crate::runner::ServiceRunner;
use crate::sys;
use crate::temps::{TempSnap, Temps};

#[derive(Debug, Clone, Default)]
pub struct GpuSnap {
    pub name: String,
    /// 利用率 %。
    pub util: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub shared_used: u64,
    pub shared_total: u64,
    /// 3D 引擎占用 %。
    pub three_d: f64,
    pub temp: f64,
    pub power: f64,
}

#[derive(Debug, Clone, Default)]
pub struct DiskSnap {
    pub name: String,
    pub model: Option<String>,
    pub media: Option<String>,
    pub total: u64,
    pub free: u64,
    pub pct: f64,
    /// 活动时间 %。
    pub active: f64,
    /// 读速率 bytes/s。
    pub read: f64,
    /// 写速率 bytes/s。
    pub write: f64,
    pub temp: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct SvcSnap {
    pub id: String,
    pub cpu: f64,
    pub mem: u64,
    pub gpu_mem: u64,
    pub gpu_shared: u64,
    pub gpu_3d: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ProcSnap {
    pub pid: u32,
    pub name: String,
    pub exe: String,
    pub svc: Option<String>,
    pub cpu: f64,
    pub mem: u64,
    pub gpu_mem: u64,
    pub gpu_shared: u64,
    pub gpu_3d: f64,
    pub net_down: f64,
    pub net_up: f64,
    pub disk: f64,
    pub disk_read: f64,
    pub disk_write: f64,
}

#[derive(Debug, Clone, Default)]
pub struct MonitorSnapshot {
    /// Unix 毫秒。
    pub ts: f64,
    pub uptime: f64,
    pub cpu: f64,
    /// 逻辑处理器数。
    pub cores: u32,
    pub cpu_name: String,
    pub cpu_physical_cores: u32,
    pub mem_config: String,
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_pct: f64,
    pub gpu: Option<GpuSnap>,
    pub cpu_temp: Option<f64>,
    pub mem_temp: Option<f64>,
    pub cpu_temp_src: String,
    pub mem_temp_src: String,
    /// 每进程网速数据源（内核 ETW）是否可用。
    pub net_proc_ok: bool,
    pub net_proc_error: String,
    pub disks: Vec<DiskSnap>,
    pub net_up: f64,
    pub net_down: f64,
    /// 自程序启动以来累计（字节）。
    pub net_up_total: f64,
    pub net_down_total: f64,
    pub services: Vec<SvcSnap>,
    pub procs: Vec<ProcSnap>,
}

struct ViewState {
    view_active: bool,
    view_detail: bool,
    history: bool,
    has_running: bool,
    history_threshold: f64,
    overlay: bool,
}

pub struct Monitor {
    runner: Arc<ServiceRunner>,
    snap: Mutex<Arc<MonitorSnapshot>>,
    view: Mutex<ViewState>,
    history: Mutex<Option<Arc<SampleHistoryStore>>>,
    started: AtomicBool,
}

impl Monitor {
    pub fn new(runner: Arc<ServiceRunner>) -> Arc<Self> {
        Arc::new(Self {
            runner,
            snap: Mutex::new(Arc::new(MonitorSnapshot::default())),
            view: Mutex::new(ViewState {
                view_active: true,
                view_detail: false,
                history: true,
                has_running: false,
                history_threshold: 90.0,
                overlay: false,
            }),
            history: Mutex::new(None),
            started: AtomicBool::new(false),
        })
    }

    /// 采样历史写入器（现役：有服务运行时每 2 秒一条）。
    pub fn set_history(&self, store: Arc<SampleHistoryStore>) {
        *self.history.lock().unwrap() = Some(store);
    }

    pub fn snapshot(&self) -> Arc<MonitorSnapshot> {
        self.snap.lock().unwrap().clone()
    }

    /// 界面所在分区：`active=false` 停止采样；`proc_detail=true` 时才读每进程 IO。
    pub fn set_view(&self, active: bool, proc_detail: bool) {
        let mut v = self.view.lock().unwrap();
        v.view_active = active;
        v.view_detail = proc_detail;
    }

    /// 采样历史开关、阈值与「是否有服务在跑」：离开资源页时也保持轻量采样。
    pub fn set_recording(&self, enabled: bool, has_running: bool, threshold_pct: f64) {
        let mut v = self.view.lock().unwrap();
        v.history = enabled;
        v.has_running = has_running;
        v.history_threshold = if threshold_pct.is_finite() { threshold_pct.clamp(1.0, 100.0) } else { 90.0 };
    }

    /// 流量悬浮窗开启时保持轻量采样（不开启 ETW / 每进程 IO），保证切到服务页也有实时网速。
    pub fn set_overlay(&self, enabled: bool) {
        self.view.lock().unwrap().overlay = enabled;
    }

    pub fn spawn(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        let _ = thread::Builder::new()
            .name("ail-monitor".into())
            .spawn(move || {
                let mut sampler = Sampler::new(this.runner.clone());
                let mut tick: u64 = 0;
                loop {
                    let (active, detail, record, threshold) = {
                        let v = this.view.lock().unwrap();
                        (
                            v.view_active || v.overlay || (v.history && v.has_running),
                            v.view_active && v.view_detail,
                            v.history && v.has_running,
                            v.history_threshold,
                        )
                    };
                    if !active {
                        sampler.reset_baselines();
                        thread::sleep(Duration::from_millis(400));
                        continue;
                    }
                    let snap = sampler.sample(detail);
                    if record {
                        tick += 1;
                        if tick % 2 == 0 {
                            let h = this.history.lock().unwrap().clone();
                            if let Some(h) = h {
                                if crate::history::should_record(&snap, threshold) {
                                    h.record(&snap, &this.runner);
                                }
                            }
                        }
                    }
                    *this.snap.lock().unwrap() = Arc::new(snap);
                    thread::sleep(Duration::from_millis(1000));
                }
            });
    }
}

struct GpuCounters {
    q: PdhQuery,
    adapter_ded: Option<PdhCounter>,
    adapter_shared: Option<PdhCounter>,
    /// 每进程驻留在本机显存里的字节数。不能用 `Dedicated Usage`：Win11 的 DWM
    /// 会把显存提交/配额算进去（实测 12.7GB，远超适配器实际专用显存），
    /// 与任务管理器一致的「专用 GPU 内存」口径是 `Local Usage`（实测 DWM 约 0.6GB）。
    proc_local: Option<PdhCounter>,
    proc_ded_fallback: Option<PdhCounter>,
    proc_shared: Option<PdhCounter>,
    engine: Option<PdhCounter>,
    warm: bool,
}

struct DiskCounters {
    q: PdhQuery,
    idle: Option<PdhCounter>,
    read: Option<PdhCounter>,
    write: Option<PdhCounter>,
    warm: bool,
}

struct NetCounters {
    q: PdhQuery,
    sent: Option<PdhCounter>,
    recv: Option<PdhCounter>,
    warm: bool,
}

#[derive(Default)]
struct GpuWin {
    dedicated: u64,
    shared: u64,
    three_d: f64,
    proc_ded: HashMap<u32, u64>,
    proc_shared: HashMap<u32, u64>,
    proc_3d: HashMap<u32, f64>,
}

struct Sampler {
    runner: Arc<ServiceRunner>,
    logical: u32,
    phys_cores: u32,
    cpu_name: String,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    prev_proc: HashMap<u32, u64>,
    prev_io: HashMap<u32, (u64, u64)>,
    prev_tick: Option<Instant>,
    exe_cache: HashMap<u32, String>,
    nvml: Nvml,
    gpu: Option<GpuCounters>,
    disk: Option<DiskCounters>,
    net: Option<NetCounters>,
    drives: Vec<(String, u64, u64)>,
    drives_at: Option<Instant>,
    net_up_total: f64,
    net_down_total: f64,
    temps: Temps,
    netproc: NetProc,
    last_temps: TempSnap,
}

impl Sampler {
    fn new(runner: Arc<ServiceRunner>) -> Self {
        let gpu = PdhQuery::new().and_then(|q| {
            let adapter_ded = q.add(r"\GPU Adapter Memory(*)\Dedicated Usage");
            let adapter_shared = q.add(r"\GPU Adapter Memory(*)\Shared Usage");
            if adapter_ded.is_none() || adapter_shared.is_none() {
                return None;
            }
            Some(GpuCounters {
                adapter_ded,
                adapter_shared,
                proc_local: q.add(r"\GPU Process Memory(*)\Local Usage"),
                proc_ded_fallback: q.add(r"\GPU Process Memory(*)\Dedicated Usage"),
                proc_shared: q.add(r"\GPU Process Memory(*)\Shared Usage"),
                engine: q.add(r"\GPU Engine(*)\Utilization Percentage"),
                q,
                warm: false,
            })
        });

        let disk = PdhQuery::new().and_then(|q| {
            let idle = q.add(r"\PhysicalDisk(*)\% Idle Time");
            let read = q.add(r"\PhysicalDisk(*)\Disk Read Bytes/sec");
            let write = q.add(r"\PhysicalDisk(*)\Disk Write Bytes/sec");
            if idle.is_none() {
                return None;
            }
            Some(DiskCounters { q, idle, read, write, warm: false })
        });

        let net = PdhQuery::new().map(|q| NetCounters {
            sent: q.add(r"\Network Interface(*)\Bytes Sent/sec"),
            recv: q.add(r"\Network Interface(*)\Bytes Received/sec"),
            q,
            warm: false,
        });

        Self {
            runner,
            logical: proc::logical_cores(),
            phys_cores: proc::physical_cores(),
            cpu_name: proc::cpu_brand(),
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            prev_proc: HashMap::new(),
            prev_io: HashMap::new(),
            prev_tick: None,
            exe_cache: HashMap::new(),
            nvml: Nvml::new(),
            gpu,
            disk,
            net,
            drives: Vec::new(),
            drives_at: None,
            net_up_total: 0.0,
            net_down_total: 0.0,
            temps: Temps::new(),
            netproc: {
                let mut n = NetProc::new();
                n.start();
                n
            },
            last_temps: TempSnap::default(),
        }
    }

    fn reset_baselines(&mut self) {
        self.prev_idle = 0;
        self.prev_kernel = 0;
        self.prev_user = 0;
        self.prev_proc.clear();
        self.prev_io.clear();
        self.prev_tick = None;
    }

    fn read_gpu(&mut self) -> Option<GpuWin> {
        let g = self.gpu.as_mut()?;
        if !g.warm {
            g.q.collect();
            g.warm = true;
            return None;
        }
        if !g.q.collect() {
            return None;
        }
        let adapter_ded = g.adapter_ded.as_ref()?.read_array();
        if adapter_ded.is_empty() {
            return None;
        }
        let adapter_shared = g
            .adapter_shared
            .as_ref()
            .map(|c| c.read_array())
            .unwrap_or_default();

        // 选专用显存占用最大的适配器（也就是实际在用的那块）
        let mut primary: Option<String> = None;
        let (mut best_ded, mut best_shared) = (-1.0f64, -1.0f64);
        let (mut p_ded, mut p_shared) = (0u64, 0u64);
        for (name, ded) in &adapter_ded {
            let sh = adapter_shared
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| *v)
                .unwrap_or(0.0);
            if *ded > best_ded || ((ded - best_ded).abs() < 1.0 && sh > best_shared) {
                best_ded = *ded;
                best_shared = sh;
                primary = Some(name.clone());
                p_ded = *ded as u64;
                p_shared = sh as u64;
            }
        }
        let primary = primary?;

        let mut win = GpuWin {
            dedicated: p_ded,
            shared: p_shared,
            ..Default::default()
        };

        if g.proc_local.is_some() || g.proc_ded_fallback.is_some() {
            // 优先 Local Usage（驻留专用显存）；只有计数器不可用时才退回 Dedicated Usage。
            let mut rows = g
                .proc_local
                .as_ref()
                .map(|c| c.read_array())
                .unwrap_or_default();
            if rows.is_empty() {
                rows = g
                    .proc_ded_fallback
                    .as_ref()
                    .map(|c| c.read_array())
                    .unwrap_or_default();
            }
            let shared_rows = g
                .proc_shared
                .as_ref()
                .map(|c| c.read_array())
                .unwrap_or_default();
            for (name, v) in &rows {
                let Some(luid) = luid_of(name) else { continue };
                if !luid.eq_ignore_ascii_case(&primary) {
                    continue;
                }
                let pid = pid_of(name);
                if pid == 0 {
                    continue;
                }
                if *v > 0.0 {
                    *win.proc_ded.entry(pid).or_insert(0) += *v as u64;
                }
                if let Some((_, sv)) = shared_rows.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                    if *sv > 0.0 {
                        *win.proc_shared.entry(pid).or_insert(0) += *sv as u64;
                    }
                }
            }
        }

        if let Some(c) = g.engine.as_ref() {
            for (name, v) in c.read_array() {
                if !name.to_lowercase().contains("engtype_3d") {
                    continue;
                }
                let Some(luid) = luid_of(&name) else { continue };
                if !luid.eq_ignore_ascii_case(&primary) {
                    continue;
                }
                let pid = pid_of(&name);
                if pid == 0 || v <= 0.0 {
                    continue;
                }
                *win.proc_3d.entry(pid).or_insert(0.0) += v;
                win.three_d += v;
            }
        }
        Some(win)
    }

    fn read_disks(&mut self) -> Vec<DiskSnap> {
        let now = Instant::now();
        if self
            .drives_at
            .map(|t| now.duration_since(t) > Duration::from_secs(30))
            .unwrap_or(true)
        {
            self.drives = read_drives();
            self.drives_at = Some(now);
        }

        let mut out: Vec<DiskSnap> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(d) = self.disk.as_mut() {
            if !d.warm {
                d.q.collect();
                d.warm = true;
            } else if d.q.collect() {
                let idle = d.idle.as_ref().map(|c| c.read_array()).unwrap_or_default();
                let rd = d.read.as_ref().map(|c| c.read_array()).unwrap_or_default();
                let wr = d.write.as_ref().map(|c| c.read_array()).unwrap_or_default();
                for (name, idle_v) in &idle {
                    if name.to_lowercase().starts_with("_total") {
                        continue;
                    }
                    let read_v = rd
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(name))
                        .map(|(_, v)| *v)
                        .unwrap_or(0.0);
                    let write_v = wr
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(name))
                        .map(|(_, v)| *v)
                        .unwrap_or(0.0);
                    for letter in parse_disk_instance(name) {
                        let disp = if letter.is_empty() { name.clone() } else { letter.clone() };
                        if !seen.insert(disp.to_lowercase()) {
                            continue;
                        }
                        let (total, free) = self
                            .drives
                            .iter()
                            .find(|(l, _, _)| l.eq_ignore_ascii_case(&letter))
                            .map(|(_, t, f)| (*t, *f))
                            .unwrap_or((0, 0));
                        let key = disp.to_uppercase();
                        out.push(DiskSnap {
                            name: disp,
                            model: self.last_temps.disk_model.get(&key).cloned(),
                            media: self.last_temps.disk_media.get(&key).cloned(),
                            total,
                            free,
                            pct: if total > 0 {
                                ((total - free) as f64 * 1000.0 / total as f64).round() / 10.0
                            } else {
                                0.0
                            },
                            active: (100.0 - idle_v).clamp(0.0, 100.0),
                            read: read_v.max(0.0),
                            write: write_v.max(0.0),
                            temp: self.last_temps.disk_temp.get(&key).copied(),
                        });
                    }
                }
            }
        }

        if out.is_empty() {
            for (letter, total, free) in &self.drives {
                let key = letter.to_uppercase();
                out.push(DiskSnap {
                    name: letter.clone(),
                    model: self.last_temps.disk_model.get(&key).cloned(),
                    media: self.last_temps.disk_media.get(&key).cloned(),
                    total: *total,
                    free: *free,
                    pct: ((total - free) as f64 * 1000.0 / (*total).max(1) as f64).round() / 10.0,
                    active: 0.0,
                    read: 0.0,
                    write: 0.0,
                    temp: self.last_temps.disk_temp.get(&key).copied(),
                });
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    fn read_net(&mut self) -> (f64, f64) {
        let Some(n) = self.net.as_mut() else {
            return (0.0, 0.0);
        };
        if !n.warm {
            n.q.collect();
            n.warm = true;
            return (0.0, 0.0);
        }
        if !n.q.collect() {
            return (0.0, 0.0);
        }
        let mut up = 0.0;
        let mut down = 0.0;
        if let Some(c) = n.sent.as_ref() {
            for (name, v) in c.read_array() {
                if !name.to_lowercase().contains("loopback") {
                    up += v;
                }
            }
        }
        if let Some(c) = n.recv.as_ref() {
            for (name, v) in c.read_array() {
                if !name.to_lowercase().contains("loopback") {
                    down += v;
                }
            }
        }
        (up, down)
    }

    fn sample(&mut self, detail: bool) -> MonitorSnapshot {
        let now = Instant::now();
        let dt = self
            .prev_tick
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.prev_tick = Some(now);

        // ---- CPU 总占用 ----
        let mut cpu = 0.0;
        if let Some((i, k, u)) = proc::read_system_times() {
            if self.prev_kernel != 0 || self.prev_user != 0 {
                let total = (k - self.prev_kernel) + (u - self.prev_user);
                let idle = i.saturating_sub(self.prev_idle);
                if total > 0 {
                    cpu = ((total - idle) as f64 * 100.0 / total as f64).clamp(0.0, 100.0);
                }
            }
            self.prev_idle = i;
            self.prev_kernel = k;
            self.prev_user = u;
        }

        // ---- 内存 ----
        let (mem_total, mem_used, mem_pct) = match proc::read_memory() {
            Some(m) => {
                let used = m.ull_total_phys.saturating_sub(m.ull_avail_phys);
                (
                    m.ull_total_phys,
                    used,
                    if m.ull_total_phys > 0 {
                        used as f64 * 100.0 / m.ull_total_phys as f64
                    } else {
                        0.0
                    },
                )
            }
            None => (0, 0, 0.0),
        };

        // ---- 显卡 ----
        let nvml = self.nvml.query();
        let gpu_win = self.read_gpu();
        let gpu = if nvml.is_some() || gpu_win.is_some() {
            let (util, mem_used, mem_total_gpu, temp, power) =
                nvml.unwrap_or((0.0, 0, 0, 0.0, 0.0));
            let (ded, shared, three_d) = gpu_win
                .as_ref()
                .map(|g| (g.dedicated, g.shared, g.three_d))
                .unwrap_or((0, 0, 0.0));
            let name = if self.nvml.name().is_empty() {
                "GPU".to_string()
            } else {
                self.nvml.name().to_string()
            };
            Some(GpuSnap {
                name,
                util,
                mem_used: if mem_used > 0 { mem_used } else { ded },
                mem_total: mem_total_gpu,
                shared_used: shared,
                shared_total: mem_total / 2,
                three_d,
                temp,
                power,
            })
        } else {
            None
        };

        // ---- 磁盘 / 网络 ----
        self.last_temps = self.temps.update();
        let disks = self.read_disks();
        let (net_up, net_down) = self.read_net();
        if dt > 0.0 {
            self.net_up_total += net_up * dt;
            self.net_down_total += net_down * dt;
        }
        let net_map = self.netproc.ensure();
        let net_map = if net_map { self.netproc.drain() } else { HashMap::new() };

        // ---- 进程 ----
        let list = proc::enum_processes();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (pid, ppid, _) in &list {
            children.entry(*ppid).or_default().push(*pid);
        }

        let mut rows: Vec<ProcSnap> = Vec::with_capacity(list.len());
        let mut new_prev: HashMap<u32, u64> = HashMap::with_capacity(list.len());
        let mut seen: HashSet<u32> = HashSet::with_capacity(list.len());
        let (gd_map, gs_map, g3_map) = match gpu_win.as_ref() {
            Some(g) => (&g.proc_ded, &g.proc_shared, &g.proc_3d),
            None => {
                static EMPTY_U64: std::sync::OnceLock<HashMap<u32, u64>> = std::sync::OnceLock::new();
                static EMPTY_F64: std::sync::OnceLock<HashMap<u32, f64>> = std::sync::OnceLock::new();
                (
                    EMPTY_U64.get_or_init(HashMap::new),
                    EMPTY_U64.get_or_init(HashMap::new),
                    EMPTY_F64.get_or_init(HashMap::new),
                )
            }
        };

        for (pid, _ppid, name) in &list {
            seen.insert(*pid);
            let mut cpu_pct = 0.0;
            if let Some(t) = proc::process_cpu_time(*pid) {
                new_prev.insert(*pid, t);
                if dt > 0.0 {
                    if let Some(p) = self.prev_proc.get(pid) {
                        let d = t.saturating_sub(*p);
                        cpu_pct = (d as f64 / 10_000_000.0 / dt / self.logical as f64 * 100.0)
                            .clamp(0.0, 100.0);
                    }
                }
            }
            let mem = proc::process_memory(*pid).unwrap_or(0);
            let exe = match self.exe_cache.get(pid) {
                Some(e) => e.clone(),
                None => {
                    let e = proc::process_image(*pid).unwrap_or_default();
                    self.exe_cache.insert(*pid, e.clone());
                    e
                }
            };
            let mut disk_read = 0.0;
            let mut disk_write = 0.0;
            if detail {
                if let Some((r, w)) = proc::process_io(*pid) {
                    let prev = self.prev_io.get(pid).copied().unwrap_or((r, w));
                    if dt > 0.0 {
                        disk_read = r.saturating_sub(prev.0) as f64 / dt;
                        disk_write = w.saturating_sub(prev.1) as f64 / dt;
                    }
                    self.prev_io.insert(*pid, (r, w));
                }
            }
            let mut net_down = 0.0;
            let mut net_up = 0.0;
            if dt > 0.0 {
                if let Some((d, u)) = net_map.get(pid) {
                    net_down = *d as f64 / dt;
                    net_up = *u as f64 / dt;
                }
            }
            rows.push(ProcSnap {
                pid: *pid,
                name: name.clone(),
                exe,
                svc: None,
                cpu: cpu_pct,
                mem,
                gpu_mem: gd_map.get(pid).copied().unwrap_or(0),
                gpu_shared: gs_map.get(pid).copied().unwrap_or(0),
                gpu_3d: g3_map.get(pid).copied().unwrap_or(0.0),
                net_down,
                net_up,
                disk: disk_read + disk_write,
                disk_read,
                disk_write,
            });
        }
        self.prev_proc = new_prev;
        self.exe_cache.retain(|k, _| seen.contains(k));
        self.prev_io.retain(|k, _| seen.contains(k));

        let index: HashMap<u32, usize> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.pid, i))
            .collect();

        // ---- 服务归集（沿进程树展开）----
        let mut services: Vec<SvcSnap> = Vec::new();
        for (id, roots) in self.runner.service_pids() {
            let mut set: HashSet<u32> = HashSet::new();
            let mut stack = roots;
            while let Some(p) = stack.pop() {
                if !set.insert(p) {
                    continue;
                }
                if let Some(kids) = children.get(&p) {
                    stack.extend(kids.iter().copied());
                }
            }
            let mut acc = SvcSnap { id: id.clone(), ..Default::default() };
            for pid in &set {
                if let Some(&i) = index.get(pid) {
                    let row = &mut rows[i];
                    if row.svc.is_none() {
                        row.svc = Some(id.clone());
                    }
                    acc.cpu += row.cpu;
                    acc.mem += row.mem;
                    acc.gpu_mem += row.gpu_mem;
                    acc.gpu_shared += row.gpu_shared;
                    acc.gpu_3d += row.gpu_3d;
                }
            }
            services.push(acc);
        }

        // ---- 候选进程：各维度 Top 40 去重合并，界面可任意列排序 ----
        let mut keep: HashSet<usize> = HashSet::new();
        for (i, r) in rows.iter().enumerate() {
            if r.svc.is_some() {
                keep.insert(i);
            }
        }
        let metrics: [fn(&ProcSnap) -> f64; 6] = [
            |r| r.cpu,
            |r| r.mem as f64,
            |r| r.gpu_mem as f64,
            |r| r.gpu_shared as f64,
            |r| r.gpu_3d,
            |r| r.net_down + r.net_up,
        ];
        for f in metrics {
            let mut v: Vec<(f64, usize)> =
                rows.iter().enumerate().map(|(i, r)| (f(r), i)).collect();
            v.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            for (_, i) in v.into_iter().take(40) {
                keep.insert(i);
            }
        }
        let mut procs: Vec<ProcSnap> = keep.into_iter().map(|i| rows[i].clone()).collect();
        procs.sort_by(|a, b| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.mem.cmp(&a.mem))
        });

        MonitorSnapshot {
            ts: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as f64)
                .unwrap_or(0.0),
            uptime: proc::uptime_secs(),
            cpu,
            cores: self.logical,
            cpu_name: self.cpu_name.clone(),
            cpu_physical_cores: self.phys_cores,
            mem_config: crate::hwinfo::mem_config_string(),
            mem_total,
            mem_used,
            mem_pct,
            gpu,
            cpu_temp: self.last_temps.cpu,
            mem_temp: self.last_temps.mem,
            cpu_temp_src: self.last_temps.cpu_src.clone(),
            mem_temp_src: self.last_temps.mem_src.clone(),
            net_proc_ok: self.netproc.is_available(),
            net_proc_error: self.netproc.last_error.clone(),
            disks,
            net_up,
            net_down,
            net_up_total: self.net_up_total,
            net_down_total: self.net_down_total,
            services,
            procs,
        }
    }
}

/// 实例名 `pid_1108_luid_0x00000000_0x00017b37_phys_0[_eng_0_engtype_3d]` → `luid_..._phys_0`。
fn luid_of(instance: &str) -> Option<String> {
    let lower = instance.to_lowercase();
    let i = lower.find("luid_")?;
    let p = lower[i..].find("_phys_")? + i;
    let bytes = lower.as_bytes();
    let mut j = p + 6;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    Some(instance[i..j].to_string())
}

fn pid_of(instance: &str) -> u32 {
    if !instance.to_lowercase().starts_with("pid_") {
        return 0;
    }
    let rest = &instance[4..];
    let end = rest.find('_').unwrap_or(rest.len());
    rest[..end].parse().unwrap_or(0)
}

/// `\PhysicalDisk(*)` 实例名（如 `0 C:`、`1 D: E:`）→ 盘符列表。
fn parse_disk_instance(instance: &str) -> Vec<String> {
    let mut letters: Vec<String> = instance
        .split_whitespace()
        .filter(|t| t.ends_with(':'))
        .map(|t| t.to_string())
        .collect();
    if letters.is_empty() {
        letters.push(String::new());
    }
    letters
}

fn read_drives() -> Vec<(String, u64, u64)> {
    let mask = unsafe { sys::GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        if let Some((total, free)) = proc::disk_space(&letter) {
            if total > 0 {
                out.push((letter, total, free));
            }
        }
    }
    out
}
