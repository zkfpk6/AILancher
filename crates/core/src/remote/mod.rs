//! v2.0.0 手机远程控制（参考 Alma 的远程/端到端加密思路，产品本体仍是 AILancher）。
//!
//! 宿主与配对全部在 AILancher 内：
//! - AILancher 在 `0.0.0.0:51820` 上同时托管手机控制台与 `/ws` 加密通道；
//! - 配对链接使用 AILancher 自己的短协议 `ailauncher://p/<base64url>`（二进制打包，
//!   不出现地址明文），二维码/链接里携带当前全部内网地址和一台电脑的访问密钥；
//! - 仅直连（不经过中继）：跨网由用户自行用 EasyTier / Tailscale 组网；
//! - 传输全程端到端加密（P-256 ECDH + HKDF-SHA256 + AES-256-GCM）。

pub mod capture;
pub mod composite;
pub mod crypto;
pub mod input;
pub mod qr;
pub mod server;
pub mod ws;

use std::fs;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
};
#[cfg(windows)]
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
#[cfg(windows)]
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use server::{Runtime, APP_VERSION};

pub const DEFAULT_PORT: u16 = 51820;

/// `data/remote.json` 持久化的配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteConfig {
    /// 是否开启远程控制（开启后 AILancher 才监听端口、抓屏、生成二维码）。
    pub enabled: bool,
    /// 局域网监听端口。
    pub port: u16,
    /// 128-bit 配对码（base64url 22 字符）。短链接按 16 字节二进制打包。
    pub code: String,
    /// 上一个配对码（换码后保留到新码首次握手成功：旧码来客会被回复 pairing-replaced）。
    pub prev_code: String,
    /// 手动追加的地址：只存 `IPv4:端口` 或纯 `IPv4`（入口校验只接受 IPv4 且端口等于远程端口）。
    pub extra_addrs: Vec<String>,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            code: String::new(),
            prev_code: String::new(),
            extra_addrs: Vec::new(),
        }
    }
}

static CONFIG_IO_LOCK: Mutex<()> = Mutex::new(());

pub fn config_file(paths: &AppPaths) -> PathBuf {
    paths.data_dir().join("remote.json")
}

pub fn load_config(paths: &AppPaths) -> RemoteConfig {
    let p = config_file(paths);
    let mut cfg: RemoteConfig = fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if cfg.port == 0 {
        cfg.port = DEFAULT_PORT;
    }
    cfg
}

/// 写盘（与调用方持有的 cfg 锁分离，内部用全局 IO 锁串行化）。
pub fn save_config(paths: &AppPaths, cfg: &RemoteConfig) {
    let _g = CONFIG_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = config_file(paths);
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_vec_pretty(cfg) {
        let _ = fs::write(&p, s);
    }
}

/// 界面显示用的状态快照（每秒 tick 拉取一次）。
#[derive(Clone, Debug, Default)]
pub struct RemoteSnapshot {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub code: String,
    pub capture_error: String,
    pub start_error: String,
    pub link_count: usize,
    /// 当前连接类型："lan"；无连接为空串。
    pub link_kind: String,
    pub connected_ms: u64,
    pub observed_fps: f64,
    /// 手机侧下发的画面参数：自适应标记、16:9 高度、目标帧率。
    pub stream_adaptive: bool,
    pub stream_height: u32,
    pub target_fps: u32,
    /// 手机侧下发的目标码率（kbps，0=不限制）。
    pub stream_kbps: u32,
    pub frame_width: u32,
    pub frame_height: u32,
    pub quality: u8,
    pub lan_ips: Vec<String>,
    /// 手动追加的地址（界面按输入原样展示，不依赖网卡枚举）。
    pub extra_addrs: Vec<String>,
    pub frames_sent: u64,
    pub inputs: u64,
    pub prev_code_pending: bool,
    /// 二维码里编码的 AILancher 短配对链接（`ailauncher://p/<base64url>`）。
    /// 仅在远程服务启动后生成；包含当前全部内网地址，地址不出现明文。
    pub qr_link: String,
    /// 二维码 PNG 的绝对路径（界面直接用图片控件显示）。
    pub qr_path: String,
}

impl RemoteSnapshot {
    /// 页面标题用的地址总数：网卡地址 + 手动地址，按 host:port 去重。
    pub fn address_count(&self) -> usize {
        let mut keys: Vec<String> = self
            .lan_ips
            .iter()
            .map(|ip| format!("{}:{}", ip.trim().to_ascii_lowercase(), self.port))
            .collect();
        for a in &self.extra_addrs {
            let t = a.trim();
            if t.is_empty() {
                continue;
            }
            let has_port = t
                .rsplit_once(':')
                .map(|(_, p)| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false);
            let (host, port) = if has_port {
                let (h, p) = t.rsplit_once(':').unwrap();
                (h, p.parse::<u16>().unwrap_or(self.port))
            } else {
                (t, self.port)
            };
            // 与二维码保持一致：只统计能写进短协议的 IPv4 + 同端口地址。
            if port == self.port && host.parse::<Ipv4Addr>().is_ok() {
                keys.push(format!("{}:{}", host.to_ascii_lowercase(), port));
            }
        }
        keys.sort();
        keys.dedup();
        keys.len()
    }
}

/// AILancher 手机控制台的数据/动作桥。由 `ail-app` 实现（服务运行器、资源监控、
/// 设置都在 app 层），`remote::server` 只负责把手机发来的 `ctl` 请求转给这里。
/// 所有方法都在持有 E2E 会话的读线程上调用，实现方必须自行保证线程安全。
pub trait MobileHost: Send + Sync {
    /// 首页/资源/服务列表的一次性快照（JSON 由手机端直接消费）。
    fn snapshot(&self) -> serde_json::Value;
    /// 轻量快照：`proc_limit` 只限制进程列表条数，服务/资源数据仍完整。
    fn snapshot_limited(&self, _proc_limit: usize) -> serde_json::Value {
        self.snapshot()
    }
    /// 发起检查 Windows 本体更新（不阻塞，结果由 `app_update_status` 轮询）。
    fn app_update_check(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 安装已检查到的 Windows 本体更新；成功后 Windows 会重启。
    fn app_update_install(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// Windows 本体更新状态。
    fn app_update_status(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 服务动作：`start` / `stop` / `restart`。
    fn service_action(&self, id: &str, action: &str) -> Result<serde_json::Value, String>;
    /// 增量日志：`from` 是上次返回的 `next`，返回 `{next, lines}`。
    fn service_logs(&self, id: &str, from: usize) -> Result<serde_json::Value, String>;
    /// 一键释放内存：`mode=trim|full`。
    fn release_memory(&self, mode: &str) -> Result<serde_json::Value, String>;
    /// 结束进程（资源页长按/详情）。
    fn kill_process(&self, pid: u32) -> Result<serde_json::Value, String>;
    /// 手机端同步电脑端配置：GitHub Token、镜像站开关与镜像列表、语言/自动更新设置。
    fn settings_summary(&self) -> serde_json::Value {
        serde_json::json!({})
    }
    /// 服务详情：字段当前值、配置文件列表与更新状态。
    fn service_detail(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 保存服务参数（字段覆盖 / 附加参数 / 附加环境变量）。
    fn service_save(&self, _id: &str, _payload: &serde_json::Value) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 模板列表（供手机端新增服务页使用）。
    fn templates(&self) -> serde_json::Value {
        serde_json::json!({ "templates": [] })
    }
    /// 从模板创建服务实例并热刷新运行器定义。
    fn template_instantiate(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 触发一次全量服务更新检查。
    fn check_updates(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "ok": false }))
    }
    /// 安装指定服务的更新。
    fn install_update(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 安装指定服务的更新（指定版本 tag；None = 最新）。
    fn install_update_tag(&self, id: &str, tag: Option<&str>) -> Result<serde_json::Value, String> {
        let _ = tag;
        self.install_update(id)
    }
    /// 逐个安装全部可安装的更新。
    fn install_all(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 安装进度：`id` 为空时返回全部正在安装/有进度的服务。
    fn progress(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 更新检查的总体进度（含逐服务状态）。
    fn check_status(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({}))
    }
    /// 停止全部服务。
    fn stop_all(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 删除服务（停服 + 删除定义 + 清 overrides / 图标缓存）。
    fn service_delete(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 采样历史：按天列表。
    fn history(&self) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 采样历史：某一天的全部记录（`day` 为空 = 今天）。
    fn history_day(&self, _day: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 采样历史：清空某一天（`day` 为空 = 清空全部）。
    fn history_clear(&self, _day: Option<&str>) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 硬件信息（`force = true` 重新采集）。
    fn hardware(&self, _force: bool) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 版本列表 + 更新状态（含发布说明）。
    fn versions(&self, _id: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 读取配置文件内容（路径只读，内容可编辑）。
    fn config_read(&self, _id: &str, _key: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
    /// 保存配置文件内容（校验 + 备份 `.bak.json`）。
    fn config_save(&self, _id: &str, _key: &str, _text: &str) -> Result<serde_json::Value, String> {
        Err("unsupported".into())
    }
}

/// 枚举本机全部可用 IPv4 地址（含 EasyTier、Tailscale、ZeroTier 等虚拟网卡）。
///
/// 顺序：默认路由出口 IP 优先，其余按系统适配器顺序；回环、链路本地和重复地址排除。
/// 这一份列表既用于 PC 页面展示，也直接编码进配对二维码和断线后的地址同步帧。
#[cfg(windows)]
fn adapters_ipv4() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    for _ in 0..4 {
        let mut buf = vec![0u8; size as usize];
        let base = buf.as_mut_ptr() as *mut windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH;
        let rc = unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(base), &mut size) };
        if rc == 0 {
            let mut cur = base;
            while !cur.is_null() {
                let aa = unsafe { &*cur };
                if aa.OperStatus == IfOperStatusUp {
                    let mut ua = aa.FirstUnicastAddress;
                    while !ua.is_null() {
                        let u = unsafe { &*ua };
                        let sa = u.Address.lpSockaddr;
                        if !sa.is_null() && unsafe { (*sa).sa_family } == AF_INET {
                            let sin = unsafe { &*(sa as *const SOCKADDR_IN) };
                            let ip = Ipv4Addr::from(unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes());
                            if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                                let s = ip.to_string();
                                if !out.contains(&s) {
                                    out.push(s);
                                }
                            }
                        }
                        ua = u.Next;
                    }
                }
                cur = aa.Next;
            }
            break;
        }
        // ERROR_BUFFER_OVERFLOW = 111：按系统回填的 size 重试。
        if rc != 111 || size == 0 {
            break;
        }
    }
    out
}

#[cfg(not(windows))]
fn adapters_ipv4() -> Vec<String> {
    Vec::new()
}

pub(crate) fn lan_ips() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 默认路由出口 IP 放最前（UDP connect 不发包，只做路由查找）
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(a) = sock.local_addr() {
                if let IpAddr::V4(ip) = a.ip() {
                    if !ip.is_loopback() && !ip.is_link_local() && !out.contains(&ip.to_string()) {
                        out.push(ip.to_string());
                    }
                }
            }
        }
    }
    for ip in adapters_ipv4() {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    if out.is_empty() {
        if let Ok(addrs) = (server::host_name().as_str(), 0u16).to_socket_addrs() {
            for a in addrs {
                if let IpAddr::V4(ip) = a.ip() {
                    if !ip.is_loopback() && !ip.is_link_local() && !out.contains(&ip.to_string()) {
                        out.push(ip.to_string());
                    }
                }
            }
        }
    }
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// AILancher 自有短配对协议：二维码/链接本身就是完整凭证，不再单独展示配对码。
///
/// `ailauncher://p/<base64url>` 的二进制包体：
/// - version 1：`[0x01][key:16][IPv4:4]...`，端口固定 51820；
/// - version 2（自定义端口）：`[0x02][port:u16 BE][key:16][IPv4:4]...`。
///
/// 3 个默认端口地址正好 54 个字符，地址不会以明文出现在链接里。
/// 手机扫到后会把所有端点保存下来，按自身网段筛选并测量延迟，自动选最低延迟的那一个。
fn preferred_link(s: &RemoteSnapshot) -> String {
    if s.code.is_empty() {
        return String::new();
    }
    // 内网网卡 + 手动追加地址一起进配对链接。短协议只装 IPv4 + 同一端口：
    // 网卡枚举与手动地址入口都只收这类地址，域名/自定义端口既不入计数也不入链接。
    let mut eps: Vec<(String, u16)> = Vec::new();
    for ip in &s.lan_ips {
        let host = ip.trim();
        if !host.is_empty() {
            eps.push((host.to_string(), s.port.max(1)));
        }
    }
    for addr in &s.extra_addrs {
        let t = addr.trim();
        if t.is_empty() {
            continue;
        }
        // 短协议只装 IPv4 + 同一端口；旧配置里的域名/自定义端口不写进二维码，
        // 避免生成扫码端会拒绝的 ailauncher://pair? 旧格式。
        let (host, port) = match t.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                (h.to_string(), p.parse::<u16>().unwrap_or(s.port.max(1)))
            }
            _ => (t.to_string(), s.port.max(1)),
        };
        if port == s.port.max(1) && host.parse::<Ipv4Addr>().is_ok() {
            eps.push((host, port));
        }
    }
    if eps.is_empty() {
        // 没有任何网卡时仍要能出码；回环地址只作为占位，手机侧会明确提示不可达。
        eps.push(("127.0.0.1".into(), s.port.max(1)));
    }
    let mut seen: Vec<String> = Vec::new();
    eps.retain(|(h, p)| {
        let key = format!("{}:{}", h.to_ascii_lowercase(), p);
        if seen.contains(&key) || seen.len() >= 16 {
            false
        } else {
            seen.push(key);
            true
        }
    });
    // eps 只含同端口 IPv4（构造阶段已过滤），直接打包成短链接；最多 16 个端点。
    let ips: Vec<String> = eps.into_iter().map(|(h, _)| h).collect();
    packed_link(&s.code, s.port.max(1), &ips).unwrap_or_default()
}

/// 把访问密钥、端口和全部 IPv4 地址打包成一个短链接。密钥必须是 16 字节；
/// 旧版 32 字节配置在启动时会被迁移成 16 字节（旧手机需要重新配对一次）。
fn packed_link(code: &str, port: u16, ips: &[String]) -> Option<String> {
    let key = crypto::b64u_decode(code).ok()?;
    if key.len() != 16 {
        return None;
    }
    let mut body = Vec::with_capacity(1 + 2 + key.len() + ips.len() * 4);
    if port == DEFAULT_PORT {
        body.push(1);
    } else {
        body.push(2);
        body.extend_from_slice(&port.to_be_bytes());
    }
    body.extend_from_slice(&key);
    for raw in ips {
        if let Ok(ip) = raw.trim().parse::<Ipv4Addr>() {
            body.extend_from_slice(&ip.octets());
        }
    }
    let header_len = 1 + if port == DEFAULT_PORT { 0 } else { 2 };
    if body.len() <= header_len + key.len() {
        return None;
    }
    Some(format!("ailauncher://p/{}", crypto::b64u_encode(&body)))
}

/// 按链接内容生成（或复用）二维码 PNG，返回绝对路径。文件名用内容的 FNV-1a 摘要，
/// 链接或配对码变了自然换成新文件，未变则复用已生成的图片。
fn qr_png_path(paths: &AppPaths, link: &str) -> Option<String> {
    if link.is_empty() {
        return None;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in link.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    let path = paths.data_dir().join(format!("qr-{hash:016x}.png"));
    if !path.exists() {
        let png = qr::encode_png(link, 8, 3).ok()?;
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("png.tmp");
        fs::write(&tmp, png).ok()?;
        fs::rename(&tmp, &path).ok()?;
        // 顺手清掉更早生成的二维码，只保留最近 4 张，避免 data 目录越积越多。
        if let Ok(rd) = fs::read_dir(paths.data_dir()) {
            let mut olds: Vec<(std::time::SystemTime, PathBuf)> = rd
                .filter_map(|e| e.ok())
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.starts_with("qr-") && n.ends_with(".png") && e.path() != path
                })
                .filter_map(|e| e.metadata().ok().and_then(|m| m.modified().ok()).map(|t| (t, e.path())))
                .collect();
            olds.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, p) in olds.into_iter().skip(3) {
                let _ = fs::remove_file(p);
            }
        }
    }
    Some(path.to_string_lossy().to_string())
}

/// 安卓客户端下载页：远程页「手机 App」卡片上的二维码就是它。
pub const ANDROID_APP_URL: &str = "https://github.com/zkfpk6/AILancher-Android/releases/latest";

/// 生成（或复用）安卓客户端下载二维码，写入 `data/android-app-qr.png`。
/// 固定文件名，不参与配对二维码（`qr-<hash>.png`）按内容轮换的清理，避免页面刷新后图片被删。
pub fn android_app_qr(paths: &AppPaths) -> Option<String> {
    let path = paths.data_dir().join("android-app-qr.png");
    if !path.exists() {
        let png = qr::encode_png(ANDROID_APP_URL, 8, 3).ok()?;
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("png.tmp");
        fs::write(&tmp, png).ok()?;
        fs::rename(&tmp, &path).ok()?;
    }
    Some(path.to_string_lossy().to_string())
}

pub struct RemoteManager {
    paths: AppPaths,
    cfg: Arc<Mutex<RemoteConfig>>,
    rt: Mutex<Option<Arc<Runtime>>>,
    start_error: Mutex<String>,
    /// 手机控制台桥；未注入时 `ctl` 请求返回 `host-unavailable`（仅远程画面仍可用）。
    host: Mutex<Option<Arc<dyn MobileHost>>>,
}

impl RemoteManager {
    pub fn new(paths: AppPaths) -> Arc<Self> {
        let mut cfg = load_config(&paths);
        let mut dirty = false;
        // 短链接只能携带 16 字节密钥。旧版 43 字符配置在第一次启动时迁移，
        // 旧码放进 prev_code，旧手机第一次来连会收到 pairing-replaced，提示重新配对。
        let code_ok = crypto::b64u_decode(&cfg.code)
            .map(|b| b.len() == 16)
            .unwrap_or(false);
        if !code_ok {
            cfg.prev_code = cfg.code.clone();
            if let Ok(code) = crypto::generate_code() {
                cfg.code = code;
                dirty = true;
            }
        }
        if cfg.prev_code == cfg.code {
            cfg.prev_code.clear();
            dirty = true;
        }
        // 远程开关是持久化设置：升级/重启后保留用户上次的选择。
        // 之前这里每次启动强制写 enabled=false，导致每次升级都要重新打开开关。
        // 首次安装默认 Off；只有用户显式关闭才写 false。
        // 启动失败也不能把 enabled 写回 false，否则用户看不到“已开启但启动失败”的错误状态。
        // 测试钩子：AIL_REMOTE_ON=1 强制开启（不写盘）；AIL_REMOTE_PORT 覆盖端口（不写盘）
        let mut forced = false;
        if std::env::var("AIL_REMOTE_ON").map(|v| v == "1").unwrap_or(false) {
            cfg.enabled = true;
            forced = true;
        }
        if let Ok(p) = std::env::var("AIL_REMOTE_PORT") {
            if let Ok(port) = p.trim().parse::<u16>() {
                if port > 0 {
                    cfg.port = port;
                }
            }
        }
        if dirty {
            save_config(&paths, &cfg);
        }
        let persisted_enabled = cfg.enabled;
        let mgr = Arc::new(Self {
            paths,
            cfg: Arc::new(Mutex::new(cfg)),
            rt: Mutex::new(None),
            start_error: Mutex::new(String::new()),
            host: Mutex::new(None),
        });
        // 持久化为开启时随程序启动恢复监听；失败时保持 enabled=true，只在页面上显示错误，
        // 不要静默把用户的选择改回关闭。
        if forced || persisted_enabled {
            if let Err(e) = mgr.start_runtime() {
                if let Ok(mut g) = mgr.start_error.lock() {
                    *g = e;
                }
            }
        }
        mgr
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// 注入 AILancher 手机控制台桥。可在 remote 已启动后调用：运行中的
    /// `Runtime` 会立即拿到同一个桥；之后启动的 Runtime 也会继承。
    pub fn set_host(self: &Arc<Self>, host: Arc<dyn MobileHost>) {
        if let Ok(mut g) = self.host.lock() {
            *g = Some(host.clone());
        }
        if let Ok(rt) = self.rt.lock() {
            if let Some(rt) = rt.as_ref() {
                rt.set_host(host);
            }
        }
    }

    fn start_runtime(self: &Arc<Self>) -> Result<(), String> {
        if self.rt.lock().map(|g| g.is_some()).unwrap_or(false) {
            return Ok(());
        }
        let port = self.cfg.lock().map(|c| c.port.max(1)).unwrap_or(DEFAULT_PORT);
        let listener = std::net::TcpListener::bind(("0.0.0.0", port))
            .map_err(|e| format!("端口 {port} 监听失败（可能被其它程序占用）：{e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("监听端口设置失败：{e}"))?;
        let rt = Runtime::new(self.paths.clone(), self.cfg.clone(), port);
        if let Some(host) = self.host.lock().ok().and_then(|g| g.clone()) {
            rt.set_host(host);
        }
        rt.spawn(listener);
        if let Ok(mut g) = self.rt.lock() {
            *g = Some(rt);
        }
        if let Ok(mut g) = self.start_error.lock() {
            g.clear();
        }
        crate::applog::info(&format!("[remote] 远程控制已启动，监听 0.0.0.0:{port}"));
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.rt.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn set_enabled(self: &Arc<Self>, on: bool) -> Result<(), String> {
        if on {
            if let Ok(mut c) = self.cfg.lock() {
                c.enabled = true;
                save_config(&self.paths, &c);
            }
            if let Err(e) = self.start_runtime() {
                // 保持 enabled=true：开关仍显示开启，页面显示错误 banner 让用户重试；
                // 旧实现写回 false，会让“升级后开关被重置”这一现象更严重。
                if let Ok(mut g) = self.start_error.lock() {
                    *g = e.clone();
                }
                return Err(e);
            }
            Ok(())
        } else {
            if let Ok(mut c) = self.cfg.lock() {
                c.enabled = false;
                save_config(&self.paths, &c);
            }
            let rt = self.rt.lock().ok().and_then(|mut g| g.take());
            if let Some(rt) = rt {
                rt.shutdown();
            }
            if let Ok(mut g) = self.start_error.lock() {
                g.clear();
            }
            crate::applog::info("[remote] 远程控制已停止，监听/抓屏/地址同步线程已释放");
            Ok(())
        }
    }

    /// 换一个配对码：旧码进入 prev_code（旧链接收到 pairing-replaced），现有连接全部断开。
    pub fn rotate_code(&self) {
        let Ok(new_code) = crypto::generate_code() else {
            return;
        };
        {
            let Ok(mut c) = self.cfg.lock() else { return };
            c.prev_code = c.code.clone();
            c.code = new_code;
            save_config(&self.paths, &c);
        }
        let rt = self.rt.lock().ok().and_then(|g| g.clone());
        if let Some(rt) = rt {
            let links: Vec<Arc<server::PhoneLink>> = rt.links.lock().map(|l| l.clone()).unwrap_or_default();
            for l in links {
                l.destroy();
            }
        }
        crate::applog::info("[remote] 已更换配对码");
    }

    /// 手动追加一条连接地址：`host`、`host:port` 都行，没写端口按当前端口补齐。
    /// 只做格式校验（不探测连通性），重复地址直接忽略。
    pub fn add_extra_addr(&self, raw: &str) -> Result<String, String> {
        let t = raw.trim();
        if t.is_empty() {
            return Err(crate::i18n::tr("请输入地址").into());
        }
        if t.len() > 128 || t.contains(char::is_whitespace) {
            return Err(crate::i18n::tr("地址不合法（不能包含空格，长度不超过 128）").into());
        }
        let (host, port) = match t.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h, p.parse::<u16>().ok()),
            _ => (t, None),
        };
        if host.is_empty() || host.contains('/') || host.contains('\\') {
            return Err(crate::i18n::tr("地址不合法（只要主机或 IP，不要带路径）").into());
        }
        // 配对二维码只使用 ailauncher://p/<base64url> 短协议：IPv4 + 同一远程端口。
        // 域名/自定义端口无法编码进短协议，旧 pair 格式又已被扫码校验拒绝，所以在入口直接说清楚。
        let ip: Ipv4Addr = host
            .parse()
            .map_err(|_| crate::i18n::tr("只支持 IPv4 地址（域名/自定义端口无法写进配对二维码）").to_string())?;
        let Ok(mut c) = self.cfg.lock() else {
            return Err(crate::i18n::tr("配置忙，请重试").into());
        };
        let shown = match port {
            Some(p) if p != c.port => {
                return Err(crate::i18n::tr("端口必须与远程端口一致").into());
            }
            _ => format!("{ip}:{}", c.port),
        };
        // 网卡已发现的同一 IP 再手动添加，不会增加地址数，也不会刷新二维码；
        // 旧实现静默 Ok，页面于是“添加成功但标题仍 1 个地址”。这里明确报错。
        if lan_ips().iter().any(|a| {
            a.trim()
                .parse::<Ipv4Addr>()
                .map(|x| x == ip)
                .unwrap_or(false)
        }) {
            return Err(crate::i18n::tr("该地址已在列表中").into());
        }
        if c.extra_addrs.iter().any(|a| a.eq_ignore_ascii_case(&shown)) {
            return Err(crate::i18n::tr("该地址已在列表中").into());
        }
        if c.extra_addrs.len() >= 8 {
            return Err(crate::i18n::tr("手动地址最多 8 条").into());
        }
        c.extra_addrs.push(shown.clone());
        save_config(&self.paths, &c);
        crate::applog::info(&format!("[remote] 手动追加地址 {shown}"));
        Ok(shown)
    }

    /// 删掉一条手动地址（按界面显示的字符串精确匹配）。
    pub fn remove_extra_addr(&self, addr: &str) {
        let Ok(mut c) = self.cfg.lock() else { return };
        let before = c.extra_addrs.len();
        c.extra_addrs.retain(|a| !a.eq_ignore_ascii_case(addr.trim()));
        if c.extra_addrs.len() != before {
            save_config(&self.paths, &c);
            crate::applog::info(&format!("[remote] 已删除手动地址 {addr}"));
        }
    }

    pub fn snapshot(&self) -> RemoteSnapshot {
        let (enabled, port, code, prev_pending, extra_addrs) = {
            let c = self.cfg.lock().unwrap_or_else(|e| e.into_inner());
            (c.enabled, c.port, c.code.clone(), !c.prev_code.is_empty(), c.extra_addrs.clone())
        };
        let height = server::STREAM_DEFAULT_HEIGHT;
        let fps = server::STREAM_DEFAULT_FPS;
        let mut s = RemoteSnapshot {
            enabled,
            running: false,
            port,
            code,
            stream_adaptive: true,
            stream_height: height,
            target_fps: fps,
            frame_width: server::stream_width_for(height),
            frame_height: 0,
            quality: server::stream_jpeg_quality(height),
            prev_code_pending: prev_pending,
            extra_addrs,
            ..Default::default()
        };
        s.start_error = self.start_error.lock().map(|g| g.clone()).unwrap_or_default();
        let rt = self.rt.lock().ok().and_then(|g| g.clone());
        if let Some(rt) = rt {
            s.running = true;
            // 只有远程服务真正启动后才枚举网卡、生成二维码；关闭状态下
            // 不执行 GetAdaptersAddresses，也不生成/刷新 QR 文件。
            s.lan_ips = lan_ips();
            s.qr_link = preferred_link(&s);
            s.qr_path = qr_png_path(&self.paths, &s.qr_link).unwrap_or_default();
            s.capture_error = rt.capture_error.lock().map(|g| g.clone()).unwrap_or_default();
            s.observed_fps = rt.measured_fps_x10.load(Ordering::Relaxed) as f64 / 10.0;
            s.stream_adaptive = rt.stream_adaptive.load(Ordering::Relaxed);
            s.stream_height = rt.stream_height.load(Ordering::Relaxed);
            s.target_fps = rt.stream_fps.load(Ordering::Relaxed);
            s.stream_kbps = rt.stream_kbps.load(Ordering::Relaxed);
            s.frame_width = server::stream_width_for(s.stream_height);
            s.quality = server::stream_jpeg_quality(s.stream_height);
            s.frames_sent = rt.frames_sent.load(Ordering::Relaxed);
            s.inputs = rt.inputs.load(Ordering::Relaxed);
            let links: Vec<Arc<server::PhoneLink>> = rt
                .links
                .lock()
                .map(|l| l.iter().filter(|x| x.is_alive()).cloned().collect())
                .unwrap_or_default();
            s.link_count = links.len();
            if let Some(first) = links.first() {
                s.link_kind = first.kind.as_str().to_string();
                s.connected_ms = now_ms().saturating_sub(first.since_ms);
            }
            if let Some(f) = rt.latest.lock().ok().and_then(|g| g.clone()) {
                s.frame_width = f.w;
                s.frame_height = f.h;
            }
        }
        s
    }

    /// 版本号（供界面/状态展示）。
    pub fn version() -> &'static str {
        APP_VERSION
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteSnapshot, crypto, preferred_link, server};

    // 16 字节测试密钥（00..0f），base64url 22 字符。
    const TEST_CODE: &str = "AAECAwQFBgcICQoLDA0ODw";

    fn snapshot(ips: Vec<&str>, port: u16) -> RemoteSnapshot {
        RemoteSnapshot {
            code: TEST_CODE.into(),
            port,
            lan_ips: ips.into_iter().map(str::to_string).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn pairing_qr_is_compact_and_hides_addresses() {
        let s = snapshot(vec!["192.168.1.10", "10.0.0.8", "172.30.160.1"], 51820);
        let link = preferred_link(&s);
        assert!(link.starts_with("ailauncher://p/"));
        assert_eq!(link.len(), 54);
        assert!(!link.contains("192.168"));
        assert!(!link.contains("10.0.0.8"));
        let body = crypto::b64u_decode(link.trim_start_matches("ailauncher://p/")).unwrap();
        assert_eq!(body.len(), 29);
        assert_eq!(body[0], 1);
        assert_eq!(&body[1..17], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        assert_eq!(&body[17..21], &[192, 168, 1, 10]);
        assert_eq!(&body[21..25], &[10, 0, 0, 8]);
        assert_eq!(&body[25..29], &[172, 30, 160, 1]);
    }

    #[test]
    fn pairing_qr_uses_custom_port_version() {
        let s = snapshot(vec!["192.168.1.10"], 51999);
        let link = preferred_link(&s);
        assert!(link.starts_with("ailauncher://p/"));
        let body = crypto::b64u_decode(link.trim_start_matches("ailauncher://p/")).unwrap();
        assert_eq!(body[0], 2);
        assert_eq!(&body[1..3], &51999u16.to_be_bytes());
    }

    #[test]
    fn stream_presets_are_16_by_9() {
        for (h, w) in [(360u32, 640u32), (540, 960), (720, 1280), (1080, 1920)] {
            assert_eq!(server::stream_width_for(h), w);
        }
        assert_eq!(server::STREAM_FPS_OPTIONS, [15, 30, 45, 60, 90, 120, 144]);
        assert_eq!(server::STREAM_HEIGHT_OPTIONS, [360, 540, 720, 1080]);
    }

    #[test]
    fn pairing_qr_has_placeholder_when_no_lan_ips() {
        let link = preferred_link(&snapshot(vec![], 51820));
        let body = crypto::b64u_decode(link.trim_start_matches("ailauncher://p/")).unwrap();
        assert_eq!(&body[17..21], &[127, 0, 0, 1]);
    }

    #[test]
    fn address_count_includes_manual_addresses_without_double_counting() {
        let mut s = snapshot(vec!["192.168.1.10", "10.0.0.8"], 51820);
        assert_eq!(s.address_count(), 2);
        s.extra_addrs = vec!["192.168.1.10:51820".into(), "10.10.80.34:51820".into()];
        assert_eq!(s.address_count(), 3);
    }

    #[test]
    fn pairing_qr_includes_manual_ipv4_addresses() {
        let mut s = snapshot(vec!["192.168.1.10"], 51820);
        s.extra_addrs = vec!["10.10.80.34:51820".into()];
        let link = preferred_link(&s);
        assert!(link.starts_with("ailauncher://p/"));
        let body = crypto::b64u_decode(link.trim_start_matches("ailauncher://p/")).unwrap();
        assert_eq!(body.len(), 1 + 16 + 4 + 4);
        assert_eq!(&body[21..25], &[10, 10, 80, 34]);
    }

    #[test]
    fn pairing_qr_skips_domain_and_custom_port_extra_addresses() {
        let mut s = snapshot(vec!["192.168.1.10"], 51820);
        s.extra_addrs = vec!["demo.example.com:6000".into()];
        let link = preferred_link(&s);
        // 扫码端只接受 ailauncher://p/<base64url>；域名/自定义端口不能生成旧 pair 链接。
        assert!(link.starts_with("ailauncher://p/"));
        assert!(!link.contains("demo.example.com"));
    }

    #[test]
    fn invalid_code_does_not_fall_back_to_plaintext() {
        let mut s = snapshot(vec!["192.168.1.10"], 51820);
        s.code = "not-a-16-byte-key".into();
        assert!(preferred_link(&s).is_empty());
    }
}