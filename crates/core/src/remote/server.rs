//! 远程控制运行时：局域网 HTTP/WS 服务、E2E 手机连接（PhoneLink）、抓屏推流线程。
//! 只提供直连（不经过中继）；跨网由用户自行用 EasyTier / Tailscale 组网。

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::applog;
use crate::paths::AppPaths;

use super::capture::{self, Frame};
use super::crypto::{self, E2ESession, State};
use super::input;
use super::ws::{self, Sock, WsConn, WsEvent};
use super::RemoteConfig;

/// 手机侧可选的帧率与分辨率（16:9 高度）：画面参数只由手机侧决定，电脑端不设画质档位。
pub const STREAM_FPS_OPTIONS: [u32; 7] = [15, 30, 45, 60, 90, 120, 144];
pub const STREAM_HEIGHT_OPTIONS: [u32; 4] = [360, 540, 720, 1080];
pub const STREAM_DEFAULT_HEIGHT: u32 = 720;
pub const STREAM_DEFAULT_FPS: u32 = 30;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 16:9 高度对应的输出宽度（640 / 960 / 1280 / 1920）。
pub fn stream_width_for(height: u32) -> u32 {
    height.saturating_mul(16) / 9
}

/// JPEG 质量随分辨率自动取值（不需要手机侧再配一个画质参数）。
pub fn stream_jpeg_quality(height: u32) -> u8 {
    match height {
        0..=360 => 50,
        361..=540 => 55,
        541..=720 => 60,
        _ => 70,
    }
}

/// 低清预览专用质量：360p 预览只用于“看个大概”，不参与全屏远程。
/// 360p q22 的桌面上限明显低于原来的 q50；静态画面还会被帧去重拦掉。
pub fn stream_preview_jpeg_quality(height: u32) -> u8 {
    match height {
        // 低清预览只要看清布局。640x360 q6 单帧约 11KB，30fps 满帧约 330KB/s；
        // q14 实测单帧 15KB，叠加 E2E 封装后仍可能超过 350KB/s 预算。
        0..=360 => 6,
        361..=540 => 10,
        _ => 16,
    }
}

/// 目标码率（kbps）在给定帧率下的每帧字节预算；下限 1KB，避免极小码率除出 0。
pub fn bitrate_frame_budget(kbps: u32, fps: u32) -> usize {
    let raw = kbps as f64 * 1000.0 / 8.0 / fps.max(1) as f64;
    raw.max(1024.0) as usize
}

/// 码率闭环第一步：按上一帧 JPEG 体积调整编码质量。
/// 超预算 15% 且 q>20 就降 5（最低可到 16）；低于预算 70% 就升 3（最高 88）；区间内保持不动。
pub fn bitrate_next_quality(q_cur: u8, last_jpeg_len: usize, target: usize) -> u8 {
    if last_jpeg_len > target * 115 / 100 && q_cur > 20 {
        q_cur.saturating_sub(5)
    } else if last_jpeg_len * 100 < target * 70 && q_cur < 88 {
        (q_cur + 3).min(88)
    } else {
        q_cur
    }
}

/// 码率闭环第二步：目标码率 ÷ 每帧字节数得到有效帧率，超了只能降帧
/// （JPEG 体积压不到 H.264 的水平）。夹在 8..=fps 之间；kbps=0 或还没有采样时用满帧率。
pub fn bitrate_eff_fps(kbps: u32, ema_bytes: f64, fps: u32) -> f64 {
    let full = fps.max(1) as f64;
    if kbps > 0 && ema_bytes > 0.0 {
        let floor = 8.0_f64.min(full);
        ((kbps as f64 * 1000.0 / 8.0) / ema_bytes).clamp(floor, full)
    } else {
        full
    }
}

fn normalize_stream_height(h: u32) -> u32 {
    STREAM_HEIGHT_OPTIONS.iter().copied().min_by_key(|x| (*x as i64 - h as i64).abs()).unwrap_or(STREAM_DEFAULT_HEIGHT)
}

fn normalize_stream_fps(f: u32) -> u32 {
    STREAM_FPS_OPTIONS.iter().copied().min_by_key(|x| (*x as i64 - f as i64).abs()).unwrap_or(STREAM_DEFAULT_FPS)
}

const INDEX_HTML: &str = include_str!("../../assets/remote/index.html");
const E2E_JS: &str = include_str!("../../assets/remote/e2e.js");
const NOBLE_JS: &str = include_str!("../../assets/remote/vendor/noble.js");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkKind {
    Lan,
}

impl LinkKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkKind::Lan => "lan",
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn host_name() -> String {
    // 启动环境里的 COMPUTERNAME 可能被包装器改写成产品名；只接受可信值，
    // 并优先保留用户设置的原始大小写（DNS 主机名通常是全小写）。
    let from_env = std::env::var("COMPUTERNAME").ok();
    if let Some(name) = from_env.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !is_placeholder_host(name) {
            return name.to_string();
        }
    }
    #[cfg(windows)]
    if let Some(name) = physical_computer_name() {
        let name = name.trim();
        if !name.is_empty() && !is_placeholder_host(name) {
            return name.to_string();
        }
    }
    "Windows-PC".into()
}

fn is_placeholder_host(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return true;
    }
    for bad in ["ailancher", "ailauncher", "ailanucher", "windows-pc", "windows", "localhost", "android"] {
        if low == bad {
            return true;
        }
        // 包装器可能把产品名带版本一起写进 COMPUTERNAME，例如 “AILanucher 2.5.0”。
        if let Some(rest) = low.strip_prefix(bad) {
            if matches!(rest.chars().next(), Some(' ' | '-' | '_' | '.' | '/' | '(' | ':')) {
                return true;
            }
        }
    }
    false
}

/// 直接问 Windows 要本机名，避免启动环境里的 COMPUTERNAME 被改写后把产品名当成电脑名。
#[cfg(windows)]
fn physical_computer_name() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            PWSTR(buf.as_mut_ptr()).into(),
            &mut len,
        )
        .ok()?;
    }
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub struct Runtime {
    pub paths: AppPaths,
    pub cfg: Arc<Mutex<RemoteConfig>>,
    pub stop: AtomicBool,
    /// 手机侧下发的画面参数：自适应标记 + 目标高度（16:9）+ 目标帧率。默认 720p/30fps。
    pub stream_adaptive: AtomicBool,
    pub stream_height: AtomicU32,
    pub stream_fps: AtomicU32,
    /// 目标码率上限（kbps，0=不走码率控制，直接用分辨率对应质量）。
    pub stream_kbps: AtomicU32,
    pub links: Mutex<Vec<Arc<PhoneLink>>>,
    pub latest: Mutex<Option<Arc<Frame>>>,
    pub seq: AtomicU64,
    pub measured_fps_x10: AtomicUsize,
    pub frames_sent: AtomicU64,
    pub inputs: AtomicU64,
    pub capture_error: Mutex<String>,
    pub started_ms: u64,
    pub port: u16,
    pub handles: Mutex<Vec<JoinHandle<()>>>,
    /// 手机控制台桥；`None` 时 `ctl` 返回 host-unavailable。
    pub host: Mutex<Option<Arc<dyn super::MobileHost>>>,
}

impl Runtime {
    pub fn new(paths: AppPaths, cfg: Arc<Mutex<RemoteConfig>>, port: u16) -> Arc<Self> {
        Arc::new(Self {
            paths,
            cfg,
            stop: AtomicBool::new(false),
            stream_adaptive: AtomicBool::new(true),
            stream_height: AtomicU32::new(STREAM_DEFAULT_HEIGHT),
            stream_fps: AtomicU32::new(STREAM_DEFAULT_FPS),
            stream_kbps: AtomicU32::new(0),
            links: Mutex::new(Vec::new()),
            latest: Mutex::new(None),
            seq: AtomicU64::new(0),
            measured_fps_x10: AtomicUsize::new(0),
            frames_sent: AtomicU64::new(0),
            inputs: AtomicU64::new(0),
            capture_error: Mutex::new(String::new()),
            started_ms: now_ms(),
            port,
            handles: Mutex::new(Vec::new()),
            host: Mutex::new(None),
        })
    }

    pub fn set_host(&self, host: Arc<dyn super::MobileHost>) {
        if let Ok(mut g) = self.host.lock() {
            *g = Some(host);
        }
    }

    pub fn spawn(self: &Arc<Self>, listener: TcpListener) {
        let mut hs = Vec::new();
        {
            let r = self.clone();
            if let Ok(h) = thread::Builder::new().name("ail-remote-capture".into()).spawn(move || capture_loop(r)) {
                hs.push(h);
            }
        }
        {
            let r = self.clone();
            if let Ok(h) = thread::Builder::new().name("ail-remote-lan".into()).spawn(move || lan_loop(r, listener)) {
                hs.push(h);
            }
        }
        {
            let r = self.clone();
            if let Ok(h) = thread::Builder::new().name("ail-remote-addrs".into()).spawn(move || addrs_loop(r)) {
                hs.push(h);
            }
        }
        if let Ok(mut g) = self.handles.lock() {
            *g = hs;
        }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let links: Vec<Arc<PhoneLink>> = self.links.lock().map(|l| l.clone()).unwrap_or_default();
        for l in links {
            l.destroy();
        }
        // 等待局域网监听线程退出（它拥有 TcpListener，退出即释放端口）与抓屏线程退出。
        if let Ok(mut g) = self.handles.lock() {
            for h in g.drain(..) {
                let _ = h.join();
            }
        }
    }

    pub fn current_code(&self) -> String {
        self.cfg.lock().map(|c| c.code.clone()).unwrap_or_default()
    }

    pub fn current_prev_code(&self) -> Option<String> {
        self.cfg.lock().ok().and_then(|c| if c.prev_code.is_empty() { None } else { Some(c.prev_code.clone()) })
    }

    /// 用当前配对码的手机连上后，清掉 prev_code（旧链接从此按普通错码处理）。
    pub fn clear_prev_code(&self) {
        let mut changed = false;
        if let Ok(mut c) = self.cfg.lock() {
            if !c.prev_code.is_empty() {
                c.prev_code.clear();
                changed = true;
                super::save_config(&self.paths, &c);
            }
        }
        let _ = changed;
    }

    pub fn link_count(&self) -> usize {
        self.links.lock().map(|l| l.iter().filter(|x| x.is_alive()).count()).unwrap_or(0)
    }

    pub fn add_link(&self, l: Arc<PhoneLink>) {
        if let Ok(mut g) = self.links.lock() {
            g.push(l);
        }
    }

    pub fn remove_link(&self, l: &Arc<PhoneLink>) {
        if let Ok(mut g) = self.links.lock() {
            g.retain(|x| !Arc::ptr_eq(x, l));
        }
    }

    /// 当前是否只有低清预览订阅者。只要存在一个全屏订阅者，就按全屏参数推流。
    fn preview_only_mode(&self) -> bool {
        let links = self.links.lock().map(|l| l.clone()).unwrap_or_default();
        let mut has_preview = false;
        let mut has_full = false;
        for l in links {
            if !l.is_screen_wanted() {
                continue;
            }
            if l.is_preview() {
                has_preview = true;
            } else {
                has_full = true;
            }
        }
        has_preview && !has_full
    }

    pub fn status_json(&self) -> serde_json::Value {
        let preview_only = self.preview_only_mode();
        let adaptive = if preview_only {
            false
        } else {
            self.stream_adaptive.load(Ordering::Relaxed)
        };
        let (height, fps) = if preview_only {
            (360, 30)
        } else {
            (
                self.stream_height.load(Ordering::Relaxed),
                self.stream_fps.load(Ordering::Relaxed),
            )
        };
        let width = stream_width_for(height);
        serde_json::json!({
            "t": "status",
            "version": APP_VERSION,
            "name": "Windows",
            "host": host_name(),
            "fps": fps,
            "width": width,
            "height": height,
            "adaptive": adaptive,
            "quality": stream_jpeg_quality(height),
        })
    }

    /// 当前全部内网端点（含 EasyTier / Tailscale 虚拟网卡），供手机静默更新地址列表。
    pub fn addrs_json(&self) -> serde_json::Value {
        serde_json::json!({
            "t": "addrs",
            "port": self.port,
            "e": super::lan_ips(),
        })
    }

    pub fn broadcast_status(&self) {
        let v = self.status_json();
        let links: Vec<Arc<PhoneLink>> = self.links.lock().map(|l| l.clone()).unwrap_or_default();
        for l in links {
            l.send_json(&v);
        }
    }

    pub fn broadcast_addrs(&self) {
        let v = self.addrs_json();
        let links: Vec<Arc<PhoneLink>> = self.links.lock().map(|l| l.clone()).unwrap_or_default();
        for l in links {
            l.send_json(&v);
        }
    }

    /// 手机端下发画面参数（分辨率 16:9 + 帧率 + 是否自适应）。参数完全由手机侧决定，
    /// 电脑端只负责按这组参数抓屏/编码/推流，并把新参数回显给手机。
    pub fn set_stream(&self, adaptive: bool, height: u32, fps: u32) -> bool {
        let h = normalize_stream_height(height);
        let f = normalize_stream_fps(fps);
        // 三个值必须都 swap 后再比较：用 || 串联会短路，导致「自适应开关变了但分辨率没变」时
        // 后面的 height/fps 根本没写入（预览从 720p 切 360p 失效的根因）。
        let prev_adaptive = self.stream_adaptive.swap(adaptive, Ordering::Relaxed);
        let prev_height = self.stream_height.swap(h, Ordering::Relaxed);
        let prev_fps = self.stream_fps.swap(f, Ordering::Relaxed);
        let changed = prev_adaptive != adaptive || prev_height != h || prev_fps != f;
        if changed {
            self.broadcast_status();
        }
        changed
    }

    /// 目标码率（kbps，0 = 关闭码率控制）。用编码质量的闭环调节逼近目标码率，
    /// 因为抓屏链路只能给 JPEG 质量，没有真正的码率控制器。
    pub fn set_kbps(&self, kbps: u32) -> bool {
        let prev = self.stream_kbps.swap(kbps, Ordering::Relaxed);
        prev != kbps
    }
}

/* ------------------------------------------------------------------ 抓屏循环 */

/// 轻量帧指纹：静态桌面同一张 JPEG 不再重复推给同一个连接。
fn jpeg_fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn capture_loop(rt: Arc<Runtime>) {
    let mut frames: u32 = 0;
    let mut stat_t = Instant::now();
    let mut last_ms: u128 = 0;
    let mut backend_logged = false;
    // 码率闭环状态：按上一帧实际字节数微调 JPEG 质量，逼近手机侧下发的目标码率。
    let mut q_h: u32 = 0;
    let mut q_cur: u8 = 0;
    let mut last_jpeg_len: usize = 0;
    // JPEG 每帧体积压不到目标时只能降帧，否则 8Mbps 档实际会跑到 18Mbps。
    let mut ema_bytes: f64 = 0.0;
    let prof = std::env::var_os("AIL_REMOTE_PROFILE").is_some();
    loop {
        if rt.stop.load(Ordering::SeqCst) {
            break;
        }
        let links: Vec<Arc<PhoneLink>> = rt.links.lock().map(|l| l.clone()).unwrap_or_default();
        let active = links.iter().any(|x| x.is_screen_wanted());
        if !active {
            if let Ok(mut g) = rt.latest.lock() {
                *g = None;
            }
            rt.measured_fps_x10.store(0, Ordering::Relaxed);
            frames = 0;
            backend_logged = false;
            stat_t = Instant::now();
            thread::sleep(Duration::from_millis(80));
            continue;
        }
        // 只有全部订阅者都是低清预览时才降 q；只要存在全屏连接，仍按正常画质编码。
        let preview_only = rt.preview_only_mode();
        let (height, fps) = if preview_only {
            (360, 30)
        } else {
            (
                rt.stream_height.load(Ordering::Relaxed),
                rt.stream_fps.load(Ordering::Relaxed),
            )
        };
        let adaptive = rt.stream_adaptive.load(Ordering::Relaxed);
        let width = stream_width_for(height);
        let base_quality = if preview_only { stream_preview_jpeg_quality(height) } else { stream_jpeg_quality(height) };
        let kbps = if preview_only { 0 } else { rt.stream_kbps.load(Ordering::Relaxed) };
        if q_h != height {
            q_h = height;
            q_cur = base_quality;
        }
        let quality = if kbps == 0 {
            base_quality
        } else {
            let target = bitrate_frame_budget(kbps, fps);
            q_cur = bitrate_next_quality(q_cur, last_jpeg_len, target);
            q_cur
        };
        // 有效帧率：目标码率 ÷ 每帧字节数，超了就降帧（JPEG 压不到 H.264 的体积）。
        let eff_fps = bitrate_eff_fps(kbps, ema_bytes, fps);
        let t0 = Instant::now();
        match capture::capture_jpeg(width, height, quality) {
            Ok((jpeg, fw, fh)) => {
                if let Ok(mut g) = rt.capture_error.lock() {
                    g.clear();
                }
                let seq = rt.seq.fetch_add(1, Ordering::SeqCst) + 1;
                last_jpeg_len = jpeg.len();
                ema_bytes = if ema_bytes <= 0.0 { jpeg.len() as f64 } else { ema_bytes * 0.8 + jpeg.len() as f64 * 0.2 };
                let frame = Arc::new(Frame { seq, w: fw, h: fh, jpeg });
                if let Ok(mut g) = rt.latest.lock() {
                    *g = Some(frame.clone());
                }
                for l in &links {
                    l.queue_screen(frame.clone());
                }
                frames += 1;
                if !backend_logged {
                    let (be, sw, sh) = capture::capture_status();
                    applog::info(&format!("[remote] 抓屏后端：{be}（源 {sw}x{sh}）"));
                    backend_logged = true;
                }
                last_ms = t0.elapsed().as_millis();
                let el = stat_t.elapsed();
                if el >= Duration::from_secs(1) {
                    let f10 = ((frames as f64 / el.as_secs_f64()) * 10.0).round() as usize;
                    rt.measured_fps_x10.store(f10, Ordering::Relaxed);
                    if prof {
                        applog::info(&format!(
                            "[remote] [profile] capture fps={:.1} backend={} last={}ms stream={}x{}@{}fps adaptive={} kbps={} q={} frame={}KB eff_fps={:.1}",
                            frames as f64 / el.as_secs_f64(),
                            capture::capture_backend(),
                            last_ms,
                            width,
                            height,
                            fps,
                            adaptive,
                            kbps,
                            quality,
                            frame.jpeg.len() / 1024,
                            eff_fps
                        ));
                    }
                    frames = 0;
                    stat_t = Instant::now();
                }
            }
            Err(e) => {
                if let Ok(mut g) = rt.capture_error.lock() {
                    *g = e;
                }
                thread::sleep(Duration::from_millis(400));
            }
        }
        let period = Duration::from_millis((1000.0 / eff_fps).round() as u64);
        let spent = t0.elapsed();
        if spent < period {
            thread::sleep(period - spent);
        }
    }
}

/* ------------------------------------------------------------------ 手机连接（E2E） */

struct LinkCore {
    session: Option<E2ESession>,
    ready: bool,
    /// 是否订阅了屏幕帧：只有 RemoteClient / 网页远程页发送 `stream` / `quality`
    /// 后才置 true。手机控制台（ctl）连接默认 false，不接收任何屏幕帧。
    screen: bool,
    /// 低清预览连接：服务端用较低 JPEG 质量，且静态画面去重后不再重复发送。
    preview: bool,
    pending: Option<Arc<Frame>>,
    last_hash: Option<u64>,
    frames_sent: u64,
}

pub struct PhoneLink {
    pub kind: LinkKind,
    pub rt: Arc<Runtime>,
    pub conn: Arc<WsConn>,
    pub remote: String,
    pub since_ms: u64,
    alive: AtomicBool,
    core: Mutex<LinkCore>,
    wake_mu: Mutex<()>,
    wake: Condvar,
}

impl PhoneLink {
    pub fn new(kind: LinkKind, rt: Arc<Runtime>, conn: Arc<WsConn>, remote: String) -> Arc<Self> {
        let code = rt.current_code();
        let session = E2ESession::new_responder(&code).ok();
        Arc::new(Self {
            kind,
            rt,
            conn,
            remote,
            since_ms: now_ms(),
            alive: AtomicBool::new(true),
            core: Mutex::new(LinkCore {
                session,
                ready: false,
                screen: false,
                preview: false,
                pending: None,
                last_hash: None,
                frames_sent: 0,
            }),
            wake_mu: Mutex::new(()),
            wake: Condvar::new(),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn is_ready(&self) -> bool {
        self.alive.load(Ordering::SeqCst) && self.core.lock().map(|c| c.ready).unwrap_or(false)
    }

    /// 连接已就绪且主动订阅了屏幕帧（控制台连接不订阅，抓屏线程不会为空跑）。
    pub fn is_screen_wanted(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
            && self.core.lock().map(|c| c.ready && c.screen).unwrap_or(false)
    }

    fn set_screen_subscribed(&self, preview: bool) {
        if let Ok(mut c) = self.core.lock() {
            if !c.screen || c.preview != preview {
                c.last_hash = None;
            }
            c.screen = true;
            c.preview = preview;
        }
    }

    /// 该连接是否是低清预览（仅用于抓屏质量选择）。
    pub fn is_preview(&self) -> bool {
        self.core.lock().map(|c| c.ready && c.screen && c.preview).unwrap_or(false)
    }

    fn notify_sender(&self) {
        let _g = self.wake_mu.lock();
        self.wake.notify_all();
    }

    /// 启动推流发送线程（每个连接一个）。
    pub fn start_sender(self: &Arc<Self>) {
        let l = self.clone();
        let _ = thread::Builder::new().name("ail-remote-link".into()).spawn(move || l.sender_loop());
    }

    fn sender_loop(self: Arc<Self>) {
        loop {
            if !self.is_alive() {
                break;
            }
            let frame = {
                let mut c = match self.core.lock() {
                    Ok(c) => c,
                    Err(_) => break,
                };
                if c.ready {
                    c.pending.take()
                } else {
                    None
                }
            };
            let Some(frame) = frame else {
                let g = self.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                let _ = self.wake.wait_timeout(g, Duration::from_millis(100));
                continue;
            };
            let sealed = {
                let mut c = match self.core.lock() {
                    Ok(c) => c,
                    Err(_) => break,
                };
                match c.session.as_mut() {
                    Some(s) => s.send_screen(frame.seq, frame.w, frame.h, &frame.jpeg),
                    None => None,
                }
            };
            match sealed {
                Some(bytes) => {
                    if !self.conn.send_binary(&bytes) {
                        self.destroy();
                        break;
                    }
                    self.rt.frames_sent.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut c) = self.core.lock() {
                        c.frames_sent += 1;
                    }
                }
                None => {
                    // 会话未就绪或已失败：帧放回等待下次
                    let failed = self.core.lock().map(|c| c.session.as_ref().map(|s| s.state() == State::Failed).unwrap_or(true)).unwrap_or(true);
                    if failed {
                        self.destroy();
                        break;
                    }
                }
            }
        }
    }

    pub fn queue_screen(&self, frame: Arc<Frame>) {
        if !self.is_alive() {
            return;
        }
        if let Ok(mut c) = self.core.lock() {
            if c.ready && c.screen {
                let h = jpeg_fingerprint(&frame.jpeg);
                if c.last_hash == Some(h) {
                    return;
                }
                c.last_hash = Some(h);
                c.pending = Some(frame);
            }
        }
        self.notify_sender();
    }

    fn send_json(self: &Arc<Self>, v: &serde_json::Value) {
        if !self.is_alive() {
            return;
        }
        let sealed = {
            let mut c = match self.core.lock() {
                Ok(c) => c,
                Err(_) => return,
            };
            match c.session.as_mut() {
                Some(s) => s.send_value(v),
                None => None,
            }
        };
        if let Some(b) = sealed {
            if !self.conn.send_binary(&b) {
                self.destroy();
            }
        }
    }

    /// 收到一条文本消息（握手 / JSON 控制）。
    pub fn handle_text(self: &Arc<Self>, text: &str) {
        if !self.is_alive() {
            return;
        }
        // 换码后旧配对码来客：先回 pairing-replaced 证明，再断开
        if let Some(prev) = self.rt.current_prev_code() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                if v.get("t").and_then(|x| x.as_str()) == Some("hi") {
                    if let (Some(n), Some(k)) = (v.get("n").and_then(|x| x.as_str()), v.get("k").and_then(|x| x.as_str())) {
                        if let Ok(nb) = crypto::b64u_decode(n) {
                            if k == crypto::pairing_check(&prev, &nb) {
                                let proof = crypto::pairing_proof(&prev, &nb);
                                let msg = serde_json::json!({"t":"err","message":"pairing-replaced","proof":proof}).to_string();
                                self.conn.send_text(&msg);
                                applog::info("[remote] 拒绝旧配对码连接（pairing-replaced）");
                                self.destroy();
                                return;
                            }
                        }
                    }
                }
            }
        }
        let mut out: Vec<String> = Vec::new();
        let mut flushed: Vec<Vec<u8>> = Vec::new();
        let mut failed = false;
        let mut became_ready = false;
        let mut reason: Option<String> = None;
        {
            let mut c = match self.core.lock() {
                Ok(c) => c,
                Err(_) => return,
            };
            let Some(sess) = c.session.as_mut() else {
                return;
            };
            sess.on_text(text, &mut out);
            if sess.state() == State::Failed {
                failed = true;
                reason = sess.fail_reason().map(|s| s.to_string());
            }
            if sess.take_ready() {
                became_ready = true;
                flushed = sess.flush_outbox();
            }
            if became_ready {
                c.ready = true;
            }
        }
        for t in out {
            self.conn.send_text(&t);
        }
        for b in flushed {
            self.conn.send_binary(&b);
        }
        if became_ready {
            self.on_ready();
        }
        if failed {
            applog::warn(&format!("[remote] 会话结束（{}）：{}", self.kind.as_str(), reason.unwrap_or_default()));
            self.destroy();
        }
    }

    fn on_ready(self: &Arc<Self>) {
        self.rt.clear_prev_code();
        applog::info(&format!("[remote] 手机已建立端到端加密连接（{}）", self.kind.as_str()));
        // 连接成功立即静默同步一次地址，手机侧会保存并用于后续断线重连。
        self.send_json(&self.rt.addrs_json());
        let v = self.rt.status_json();
        self.send_json(&v);
        if let Some(f) = self.rt.latest.lock().ok().and_then(|g| g.clone()) {
            self.queue_screen(f);
        }
        self.notify_sender();
    }

    /// 收到一条二进制消息（AEAD 帧）。
    pub fn handle_binary(self: &Arc<Self>, data: &[u8]) {
        if !self.is_alive() {
            return;
        }
        let res = {
            let mut c = match self.core.lock() {
                Ok(c) => c,
                Err(_) => return,
            };
            match c.session.as_mut() {
                Some(s) => s.on_binary(data),
                None => Ok(None),
            }
        };
        match res {
            Ok(Some(v)) => self.on_frame(&v),
            Ok(None) => {}
            Err(e) => {
                applog::warn(&format!("[remote] AEAD 帧错误：{e}"));
                self.destroy();
            }
        }
    }

    fn on_frame(self: &Arc<Self>, v: &serde_json::Value) {
        let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
        match t {
            "pointer" => {
                let x = v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0);
                let y = v.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0);
                if let Some(down) = v.get("down").and_then(|x| x.as_bool()) {
                    let b = v.get("b").and_then(|x| x.as_u64()).unwrap_or(1) as u32;
                    input::mouse_button(x, y, b, down);
                } else {
                    input::mouse_move(x, y);
                }
                if std::env::var_os("AIL_INPUT_DEBUG").is_some() {
                    eprintln!(
                        "[remote] pointer x={x:.4} y={y:.4} down={:?} b={:?}",
                        v.get("down"),
                        v.get("b")
                    );
                }
                self.rt.inputs.fetch_add(1, Ordering::Relaxed);
            }
            "wheel" => {
                let dy = v.get("dy").and_then(|x| x.as_f64()).unwrap_or(0.0) as i32;
                input::mouse_wheel(dy);
                self.rt.inputs.fetch_add(1, Ordering::Relaxed);
            }
            "key" => {
                let code = v.get("code").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                let mods = v.get("mods").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                let down = v.get("down").and_then(|x| x.as_bool()).unwrap_or(false);
                if code != 0 {
                    input::key(code, mods, down);
                }
                self.rt.inputs.fetch_add(1, Ordering::Relaxed);
            }
            "text" => {
                let s = v.get("s").and_then(|x| x.as_str()).unwrap_or("");
                if !s.is_empty() {
                    input::text(s);
                    self.rt.inputs.fetch_add(1, Ordering::Relaxed);
                }
            }
            "ping" => {
                let ts = v.get("ts").cloned().unwrap_or(serde_json::Value::Null);
                self.send_json(&serde_json::json!({"t":"pong","ts":ts}));
            }
            "stream" => {
                // 订阅屏幕帧：控制台 ctl 连接不会发送 stream，因此不会收到任何画面数据。
                let preview = v.get("preview").and_then(|x| x.as_bool()).unwrap_or(false);
                self.set_screen_subscribed(preview);
                let mut adaptive = v.get("adaptive").and_then(|x| x.as_bool()).unwrap_or(false);
                let mut h = v.get("height").and_then(|x| x.as_u64()).unwrap_or(STREAM_DEFAULT_HEIGHT as u64) as u32;
                let mut f = v.get("fps").and_then(|x| x.as_u64()).unwrap_or(STREAM_DEFAULT_FPS as u64) as u32;
                let kbps = v.get("kbps").and_then(|x| x.as_u64()).unwrap_or(0).min(500_000) as u32;
                if std::env::var_os("AIL_REMOTE_PROFILE").is_some() {
                    applog::info(&format!(
                        "[remote] [profile] stream-msg preview={preview} adaptive={adaptive} h={h} f={f}"
                    ));
                }
                // 预览订阅者永远固定 360p / 30fps，避免协议字段被旧客户端或竞态覆盖。
                if preview {
                    adaptive = false;
                    h = 360;
                    f = 30;
                }
                self.rt.set_kbps(if preview { 0 } else { kbps });
                if self.rt.set_stream(adaptive, h, f) {
                    applog::info(&format!(
                        "[remote] 手机侧画面参数：{}p（{}×{}）· {} fps · {}",
                        self.rt.stream_height.load(Ordering::Relaxed),
                        stream_width_for(self.rt.stream_height.load(Ordering::Relaxed)),
                        self.rt.stream_height.load(Ordering::Relaxed),
                        self.rt.stream_fps.load(Ordering::Relaxed),
                        if adaptive { "自适应" } else { "固定" }
                    ));
                }
            }
            // 兼容旧版浏览器页面的三个画质档位：映射成手机侧同一套参数。
            "quality" => {
                self.set_screen_subscribed(false);
                if let Some(l) = v.get("level").and_then(|x| x.as_u64()) {
                    let (h, f) = match l {
                        0 => (360, 15),
                        2 => (1080, 45),
                        _ => (720, 30),
                    };
                    self.rt.set_stream(false, h, f);
                }
            }
            "ctl" => self.handle_ctl(v),
            _ => {}
        }
    }

    /// 手机控制台请求：所有业务都转发给 `MobileHost`，这里只做协议与错误包装。
    /// 只有完成 E2E 握手的连接才会走到 `on_frame`，因此 `ctl` 不需要再带配对码。
    fn handle_ctl(self: &Arc<Self>, v: &serde_json::Value) {
        let id = v.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let cmd = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("");
        let host = self.rt.host.lock().ok().and_then(|g| g.clone());
        let host = match host {
            Some(h) => h,
            None => {
                self.send_json(&serde_json::json!({
                    "t": "ctl", "id": id, "ok": false, "error": "host-unavailable"
                }));
                return;
            }
        };
        let result: Result<serde_json::Value, String> = match cmd {
            "snapshot" => {
                let limit = v.get("procs").and_then(|x| x.as_u64()).unwrap_or(80) as usize;
                let data = host.snapshot_limited(limit);
                if std::env::var_os("AIL_REMOTE_PROFILE").is_some() {
                    let bytes = serde_json::to_string(&data).map(|s| s.len()).unwrap_or(0);
                    applog::info(&format!("[remote] [profile] snapshot procs={limit} payload={}KB", bytes / 1024));
                }
                Ok(data)
            }
            "app-update-check" => host.app_update_check(),
            "app-update-install" => host.app_update_install(),
            "app-update-status" => host.app_update_status(),
            "service" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
                host.service_action(sid, action)
            }
            "logs" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                let from = v.get("from").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                host.service_logs(sid, from)
            }
            "release-mem" => {
                let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("trim");
                host.release_memory(mode)
            }
            "kill" => {
                let pid = v.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                host.kill_process(pid)
            }
            "settings" => Ok(host.settings_summary()),
            "service-detail" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.service_detail(sid)
            }
            "service-save" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.service_save(sid, v)
            }
            "templates" => Ok(host.templates()),
            "template-use" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.template_instantiate(sid)
            }
            "check-updates" => host.check_updates(),
            "check-status" => host.check_status(),
            "install-update" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                let tag = v.get("tag").and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                host.install_update_tag(sid, tag.as_deref())
            }
            "install-all" => host.install_all(),
            "progress" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.progress(sid)
            }
            "stop-all" => host.stop_all(),
            "service-delete" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.service_delete(sid)
            }
            "history" => host.history(),
            "history-day" => {
                let day = v.get("day").and_then(|x| x.as_str()).unwrap_or("");
                host.history_day(day)
            }
            "history-clear" => {
                let day = v.get("day").and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                host.history_clear(day.as_deref())
            }
            "hardware" => {
                let force = v.get("force").and_then(|x| x.as_bool()).unwrap_or(false);
                host.hardware(force)
            }
            "versions" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                host.versions(sid)
            }
            "config-read" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                let key = v.get("key").and_then(|x| x.as_str()).unwrap_or("");
                host.config_read(sid, key)
            }
            "config-save" => {
                let sid = v.get("id2").and_then(|x| x.as_str()).unwrap_or("");
                let key = v.get("key").and_then(|x| x.as_str()).unwrap_or("");
                let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
                host.config_save(sid, key, text)
            }
            _ => Err(format!("unknown-cmd:{cmd}")),
        };
        match result {
            Ok(data) => self.send_json(&serde_json::json!({
                "t": "ctl", "id": id, "ok": true, "data": data
            })),
            Err(e) => self.send_json(&serde_json::json!({
                "t": "ctl", "id": id, "ok": false, "error": e
            })),
        }
    }

    /// 断开连接（发 Close 帧）并从活跃列表移除。
    pub fn destroy(self: &Arc<Self>) {
        let was = self.alive.swap(false, Ordering::SeqCst);
        self.rt.remove_link(self);
        if let Ok(mut c) = self.core.lock() {
            c.ready = false;
            c.screen = false;
            c.pending = None;
        }
        if was {
            self.conn.close();
        }
        self.notify_sender();
    }
}

/* ------------------------------------------------------------------ 局域网 HTTP + WS */

fn lan_loop(rt: Arc<Runtime>, listener: TcpListener) {
    loop {
        if rt.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let r = rt.clone();
                let _ = thread::Builder::new().name("ail-remote-conn".into()).spawn(move || {
                    handle_lan_conn(r, stream, peer);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(12));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(30));
            }
        }
    }
}

fn http_reply(stream: &mut TcpStream, code: u16, reason: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn json_reply(stream: &mut TcpStream, v: &serde_json::Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    http_reply(stream, 200, "OK", "application/json; charset=utf-8", &body)
}

fn handle_lan_conn(rt: Arc<Runtime>, stream: TcpStream, peer: SocketAddr) {
    use std::io::Write;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut stream = stream;
    let head = match ws::read_http_head(&mut stream) {
        Ok(h) => h,
        Err(_) => return,
    };
    let (first, headers) = ws::parse_http_head(&head);
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        let _ = http_reply(&mut stream, 400, "Bad Request", "text/plain; charset=utf-8", b"bad request");
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or("/");

    let is_upgrade = headers.get("upgrade").map(|u| u.eq_ignore_ascii_case("websocket")).unwrap_or(false);
    if path == "/ws" && is_upgrade {
        let Some(key) = headers.get("sec-websocket-key").cloned() else {
            return;
        };
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            ws::ws_accept_key(&key)
        );
        if stream.write_all(resp.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        let conn = WsConn::new(Sock::Plain(stream), false, Duration::from_millis(4));
        let link = PhoneLink::new(LinkKind::Lan, rt.clone(), conn.clone(), peer.to_string());
        rt.add_link(link.clone());
        link.start_sender();
        applog::info(&format!("[remote] 局域网手机接入 {peer}"));
        let mut rbuf = Vec::new();
        let mut frag = (0u8, Vec::new());
        loop {
            if !link.is_alive() {
                break;
            }
            match conn.read_event(&mut rbuf, &mut frag) {
                WsEvent::Text(t) => link.handle_text(&t),
                WsEvent::Binary(b) => link.handle_binary(&b),
                WsEvent::Timeout => continue,
                WsEvent::Closed => break,
            }
        }
        link.destroy();
        applog::info(&format!("[remote] 局域网手机断开 {peer}"));
        return;
    }

    if method != "GET" {
        let _ = http_reply(&mut stream, 405, "Method Not Allowed", "text/plain; charset=utf-8", b"method not allowed");
        return;
    }
    match path {
        "/api/info" => {
            let height = rt.stream_height.load(Ordering::Relaxed);
            let fps = rt.stream_fps.load(Ordering::Relaxed);
            let v = serde_json::json!({
                "app": "pcremote",
                "version": APP_VERSION,
                "name": host_name(),
                "os": "Windows",
                "port": rt.port,
                "fps": fps,
                "width": stream_width_for(height),
                "height": height,
                "adaptive": rt.stream_adaptive.load(Ordering::Relaxed),
                "quality": stream_jpeg_quality(height),
                "clients": rt.link_count(),
                "fake": false,
                "e2e": true,
            });
            let _ = json_reply(&mut stream, &v);
        }
        "/api/health" => {
            let v = serde_json::json!({"ok": true, "seq": rt.seq.load(Ordering::Relaxed), "clients": rt.link_count(), "sent": rt.frames_sent.load(Ordering::Relaxed)});
            let _ = json_reply(&mut stream, &v);
        }
        "/" | "/index.html" => {
            let _ = http_reply(&mut stream, 200, "OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes());
        }
        "/e2e.js" => {
            let _ = http_reply(&mut stream, 200, "OK", "text/javascript; charset=utf-8", E2E_JS.as_bytes());
        }
        "/vendor/noble.js" => {
            let _ = http_reply(&mut stream, 200, "OK", "text/javascript; charset=utf-8", NOBLE_JS.as_bytes());
        }
        _ => {
            let _ = http_reply(&mut stream, 404, "Not Found", "text/plain; charset=utf-8", b"not found");
        }
    }
}

/* ------------------------------------------------------------------ 内网地址同步 */

/// 每 3 秒检查一次内网地址；有变化（插拔网卡、EasyTier/Tailscale 上线）就静默推给手机。
fn addrs_loop(rt: Arc<Runtime>) {
    let mut last: Vec<String> = Vec::new();
    loop {
        if rt.stop.load(Ordering::SeqCst) {
            break;
        }
        let now = super::lan_ips();
        if now != last {
            last = now;
            rt.broadcast_addrs();
        }
        // 分片睡眠：停止远程控制时最多 250ms 就能退出，不必等满 3 秒。
        for _ in 0..12 {
            if rt.stop.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_hosts_are_rejected_but_real_names_kept() {
        // 启动环境把产品名/系统代号写进 COMPUTERNAME 时不能当成电脑名。
        for bad in [
            "AILancher",
            "ailanucher",
            "AILanucher 2.5.0",
            "AILancher-v2.5.0",
            "Windows-PC",
            "windows",
            "Windows 11 Pro",
            "localhost",
            "Android",
            "  ",
        ] {
            assert!(is_placeholder_host(bad), "应视为占位名：{bad:?}");
        }
        for good in ["ZKF", "DESKTOP-7H2K9QP", "Windows10-PC", "AndroidDev", "My Laptop"] {
            assert!(!is_placeholder_host(good), "不应视为占位名：{good:?}");
        }
    }

    #[test]
    fn preview_quality_ladder_is_lightweight() {
        // 低清预览只求看清布局：360p q6 / 540p q10 / 其余 q16，必须明显低于正常画质。
        assert_eq!(stream_preview_jpeg_quality(360), 6);
        assert_eq!(stream_preview_jpeg_quality(540), 10);
        assert_eq!(stream_preview_jpeg_quality(720), 16);
        assert_eq!(stream_preview_jpeg_quality(1080), 16);
        for h in STREAM_HEIGHT_OPTIONS {
            assert!(stream_preview_jpeg_quality(h) < stream_jpeg_quality(h));
        }
    }

    #[test]
    fn fps_options_cover_seven_steps() {
        assert_eq!(STREAM_FPS_OPTIONS, [15, 30, 45, 60, 90, 120, 144]);
        assert_eq!(normalize_stream_fps(144), 144);
        assert_eq!(normalize_stream_fps(100), 90);
        assert_eq!(normalize_stream_fps(0), 15);
        assert_eq!(normalize_stream_fps(1000), 144);
    }

    #[test]
    fn bitrate_budget_divides_by_fps() {
        // 8Mbps@30fps ≈ 33.3KB/帧；1Mbps@30fps 只有 4.1KB/帧，不得低于 1KB 下限。
        assert_eq!(bitrate_frame_budget(8000, 30), 33_333);
        assert_eq!(bitrate_frame_budget(1000, 30), 4_166);
        assert_eq!(bitrate_frame_budget(1000, 144), 1024);
        assert_eq!(bitrate_frame_budget(4000, 0), bitrate_frame_budget(4000, 1));
    }

    #[test]
    fn bitrate_quality_steps_down_and_up_with_bounds() {
        let target = 33_333;
        // 上一帧超预算 15% 以上且 q>20：降 5，最多压到 16。
        assert_eq!(bitrate_next_quality(50, 40_000, target), 45);
        assert_eq!(bitrate_next_quality(22, 40_000, target), 17);
        assert_eq!(bitrate_next_quality(21, 40_000, target), 16);
        assert_eq!(bitrate_next_quality(20, 40_000, target), 20);
        // 低于预算 70%：升 3，但不超过 88。
        assert_eq!(bitrate_next_quality(50, 10_000, target), 53);
        assert_eq!(bitrate_next_quality(87, 10_000, target), 88);
        assert_eq!(bitrate_next_quality(88, 10_000, target), 88);
        // 预算 70%–115% 区间内保持稳定，避免抖动。
        assert_eq!(bitrate_next_quality(60, target, target), 60);
        assert_eq!(bitrate_next_quality(60, target * 70 / 100 + 1, target), 60);
        // 刚好低于 70% 会升一档。
        assert_eq!(bitrate_next_quality(60, target * 70 / 100, target), 63);
        assert_eq!(bitrate_next_quality(60, target * 115 / 100, target), 60);
    }

    #[test]
    fn bitrate_eff_fps_drops_when_frames_exceed_budget() {
        // 8Mbps 下每帧 60KB：只能跑到约 16.7fps，而不是硬顶 30fps 输出 14Mbps。
        let f = bitrate_eff_fps(8000, 60_000.0, 30);
        assert!((f - 16.666).abs() < 0.01, "eff_fps={f}");
        // 每帧很小：夹回目标帧率上限。
        assert_eq!(bitrate_eff_fps(8000, 2_000.0, 30), 30.0);
        // 每帧很大：地板 8fps。
        assert_eq!(bitrate_eff_fps(8000, 5_000_000.0, 30), 8.0);
        // 未设码率（0）或还没有采样：直接用满帧率。
        assert_eq!(bitrate_eff_fps(0, 60_000.0, 60), 60.0);
        assert_eq!(bitrate_eff_fps(8000, 0.0, 45), 45.0);
        assert_eq!(bitrate_eff_fps(8000, 60_000.0, 0), 1.0);
    }
}
