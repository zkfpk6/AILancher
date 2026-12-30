//! 手写 RFC6455 最小 WebSocket（服务端 + 客户端，零 WS 依赖）+ 可复用 `Sock`（TCP / TLS）。
//!
//! 读取用「带超时的轮询 + 持久缓冲」：同一把 `Mutex<Sock>` 既能被读线程周期性尝试读取，
//! 也能被任意线程发送（含 TLS 的 rustls 连接，不需要拆分读写半部）。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub fn ws_accept_key(key: &str) -> String {
    use base64::Engine as _;
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

pub enum Sock {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Sock {
    fn shutdown_now(&self) {
        match self {
            Sock::Plain(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            Sock::Tls(t) => {
                let _ = t.sock.shutdown(std::net::Shutdown::Both);
            }
        }
    }
    fn set_read_timeout(&self, _d: Duration) {}
    /// 统一改为非阻塞轮询：读线程只在真正 read 的瞬间持锁，避免阻塞式读长期占锁饿死发送线程。
    fn set_nonblocking(&self, on: bool) {
        match self {
            Sock::Plain(s) => {
                let _ = s.set_nonblocking(on);
            }
            Sock::Tls(t) => {
                let _ = t.sock.set_nonblocking(on);
            }
        }
    }
    fn set_nodelay(&self) {
        match self {
            Sock::Plain(s) => {
                let _ = s.set_nodelay(true);
            }
            Sock::Tls(t) => {
                let _ = t.sock.set_nodelay(true);
            }
        }
    }
}

impl Read for Sock {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Sock::Plain(s) => s.read(buf),
            Sock::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Sock {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Sock::Plain(s) => s.write(buf),
            Sock::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Sock::Plain(s) => s.flush(),
            Sock::Tls(t) => t.flush(),
        }
    }
}

/// 构造一个 WS 帧。`mask=true` 用于客户端 → 服务端（RFC 要求必须掩码）。
fn encode_frame(opcode: u8, payload: &[u8], mask: bool) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 14);
    out.push(0x80 | (opcode & 0x0f));
    let mask_bit = if mask { 0x80u8 } else { 0 };
    if len < 126 {
        out.push(mask_bit | len as u8);
    } else if len < 65536 {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask {
        let mut key = [0u8; 4];
        let _ = getrandom::getrandom(&mut key);
        out.extend_from_slice(&key);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i & 3]));
    } else {
        out.extend_from_slice(payload);
    }
    out
}

/// 非阻塞 socket 上的可靠写：遇到 WouldBlock 小睡 1ms 重试（发送缓冲满的极端情况）。
fn write_all_nb(g: &mut Sock, data: &[u8]) -> bool {
    let mut off = 0usize;
    let mut stalls = 0u32;
    while off < data.len() {
        match g.write(&data[off..]) {
            Ok(0) => return false,
            Ok(n) => {
                off += n;
                stalls = 0;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                stalls += 1;
                if stalls > 5000 {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return false,
        }
    }
    let mut ftries = 0u32;
    loop {
        match g.flush() {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                ftries += 1;
                if ftries > 5000 {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return false,
        }
    }
}

enum Parsed {
    NeedMore,
    Frame { fin: bool, op: u8, payload: Vec<u8>, used: usize },
    Bad,
}

fn parse_frame(buf: &[u8]) -> Parsed {
    if buf.len() < 2 {
        return Parsed::NeedMore;
    }
    let fin = (buf[0] & 0x80) != 0;
    let op = buf[0] & 0x0f;
    let masked = (buf[1] & 0x80) != 0;
    let mut len = (buf[1] & 0x7f) as u64;
    let mut off = 2usize;
    if len == 126 {
        if buf.len() < 4 {
            return Parsed::NeedMore;
        }
        len = u16::from_be_bytes([buf[2], buf[3]]) as u64;
        off = 4;
    } else if len == 127 {
        if buf.len() < 10 {
            return Parsed::NeedMore;
        }
        len = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        off = 10;
    }
    if len > 16 * 1024 * 1024 {
        return Parsed::Bad;
    }
    let mask_len = if masked { 4 } else { 0 };
    let total = off + mask_len + len as usize;
    if buf.len() < total {
        return Parsed::NeedMore;
    }
    let mask = if masked { &buf[off..off + 4] } else { &[0u8; 4][..] };
    let mut payload = buf[off + mask_len..total].to_vec();
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    Parsed::Frame { fin, op, payload, used: total }
}

#[derive(Debug)]
pub enum WsEvent {
    Text(String),
    Binary(Vec<u8>),
    Timeout,
    Closed,
}

pub struct WsConn {
    sock: Mutex<Sock>,
    alive: AtomicBool,
    mask_out: bool,
}

impl WsConn {
    pub fn new(sock: Sock, mask_out: bool, _read_timeout: Duration) -> Arc<Self> {
        sock.set_nonblocking(true);
        sock.set_nodelay();
        Arc::new(Self { sock: Mutex::new(sock), alive: AtomicBool::new(true), mask_out })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn raw_send(&self, opcode: u8, payload: &[u8]) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let frame = encode_frame(opcode, payload, self.mask_out);
        let mut g = match self.sock.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let ok = write_all_nb(&mut g, &frame);
        if !ok {
            self.alive.store(false, Ordering::SeqCst);
            g.shutdown_now();
        }
        ok
    }

    pub fn send_text(&self, s: &str) -> bool {
        self.raw_send(0x1, s.as_bytes())
    }

    pub fn send_binary(&self, b: &[u8]) -> bool {
        self.raw_send(0x2, b)
    }

    /// 发送 Close 帧并关闭底层连接。
    pub fn close(&self) {
        let was = self.alive.swap(false, Ordering::SeqCst);
        let _ = was;
        if let Ok(mut g) = self.sock.lock() {
            let frame = encode_frame(0x8, &[], self.mask_out);
            let _ = write_all_nb(&mut g, &frame);
            g.shutdown_now();
        }
    }

    /// 不发 Close 帧，直接断开（强制唤醒读线程 / 停用中继时用）。
    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Ok(g) = self.sock.lock() {
            g.shutdown_now();
        }
    }

    /// 静默失效（不碰 socket，由调用方决定是否另发 kick）。
    pub fn abandon(&self) {
        self.alive.store(false, Ordering::SeqCst);
    }

    /// 读一条完整消息。带持久缓冲 `rbuf` 与分片状态 `frag`。
    pub fn read_event(&self, rbuf: &mut Vec<u8>, frag: &mut (u8, Vec<u8>)) -> WsEvent {
        loop {
            if !self.alive.load(Ordering::SeqCst) {
                return WsEvent::Closed;
            }
            // 1) 先从缓冲里拆帧
            match parse_frame(rbuf) {
                Parsed::Frame { fin, op, payload, used } => {
                    rbuf.drain(..used);
                    match op {
                        0x8 => {
                            self.alive.store(false, Ordering::SeqCst);
                            if let Ok(g) = self.sock.lock() {
                                g.shutdown_now();
                            }
                            return WsEvent::Closed;
                        }
                        0x9 => {
                            let _ = self.raw_send(0xa, &payload);
                            continue;
                        }
                        0xa => continue,
                        0x0 => {
                            if frag.0 == 0 {
                                continue;
                            }
                            frag.1.extend_from_slice(&payload);
                            if fin {
                                let op0 = frag.0;
                                let data = std::mem::take(&mut frag.1);
                                frag.0 = 0;
                                return deliver(op0, data);
                            }
                            continue;
                        }
                        0x1 | 0x2 => {
                            if !fin {
                                frag.0 = op;
                                frag.1 = payload;
                                continue;
                            }
                            return deliver(op, payload);
                        }
                        _ => continue,
                    }
                }
                Parsed::Bad => {
                    self.alive.store(false, Ordering::SeqCst);
                    if let Ok(g) = self.sock.lock() {
                        g.shutdown_now();
                    }
                    return WsEvent::Closed;
                }
                Parsed::NeedMore => {}
            }
            // 2) 从 socket 读更多（有超时，不长期持锁）
            let mut tmp = [0u8; 16384];
            let res = {
                let mut g = match self.sock.lock() {
                    Ok(g) => g,
                    Err(_) => return WsEvent::Closed,
                };
                g.read(&mut tmp)
            };
            match res {
                Ok(0) => {
                    self.alive.store(false, Ordering::SeqCst);
                    return WsEvent::Closed;
                }
                Ok(n) => {
                    rbuf.extend_from_slice(&tmp[..n]);
                    continue;
                }
                Err(e) => match e.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                        // 无数据：睡 3ms 再让上层重试（读线程仅在 read 瞬间持锁，不阻塞发送线程）
                        std::thread::sleep(Duration::from_millis(3));
                        return WsEvent::Timeout;
                    }
                    std::io::ErrorKind::Interrupted => continue,
                    _ => {
                        self.alive.store(false, Ordering::SeqCst);
                        return WsEvent::Closed;
                    }
                },
            }
        }
    }
}

fn deliver(op: u8, data: Vec<u8>) -> WsEvent {
    if op == 0x1 {
        WsEvent::Text(String::from_utf8_lossy(&data).into_owned())
    } else {
        WsEvent::Binary(data)
    }
}

/// 逐字节读 HTTP 头直到 `\r\n\r\n`（最多 16 KB）。
pub fn read_http_head(stream: &mut impl Read) -> Result<String, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut b = [0u8; 1];
    loop {
        match stream.read(&mut b) {
            Ok(0) => return Err("连接已关闭".into()),
            Ok(_) => {
                buf.push(b[0]);
                if buf.len() >= 4 && &buf[buf.len() - 4..] == b"\r\n\r\n" {
                    return Ok(String::from_utf8_lossy(&buf).into_owned());
                }
                if buf.len() > 16384 {
                    return Err("HTTP 头过长".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("读取 HTTP 头失败：{e}")),
        }
    }
}

/// 解析 HTTP 头（首行 + 小写化后的头字段）。
pub fn parse_http_head(head: &str) -> (String, std::collections::HashMap<String, String>) {
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("").to_string();
    let mut map = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (first, map)
}

/* ------------------------------------------------------------------ 中继 URL / 客户端连接 */

#[derive(Debug, Clone)]
pub struct ParsedUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub host_header: String,
}

pub fn parse_relay_url(raw: &str) -> Result<ParsedUrl, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("中继地址为空".into());
    }
    let (scheme, rest) = s.split_once("://").ok_or_else(|| "缺少协议前缀（ws:// 或 wss://）".to_string())?;
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "ws" | "http" => false,
        "wss" | "https" => true,
        _ => return Err("只支持 ws:// wss:// http:// https:// 开头的地址".into()),
    };
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix("/relay").unwrap_or(rest);
    let (hostport, path0) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    if hostport.is_empty() {
        return Err("缺少主机名".into());
    }
    let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
        let (h, tail) = stripped.split_once(']').ok_or_else(|| "IPv6 地址格式错误".to_string())?;
        let p = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "端口无效".to_string())?,
            None => if tls { 443 } else { 80 },
        };
        (h.to_string(), p)
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        (h.to_string(), p.parse::<u16>().map_err(|_| "端口无效".to_string())?)
    } else {
        (hostport.to_string(), if tls { 443 } else { 80 })
    };
    let default_port = if tls { 443 } else { 80 };
    let host_header = if port == default_port {
        if host.contains(':') { format!("[{host}]") } else { host.clone() }
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok(ParsedUrl { tls, host, port, path: path0.to_string(), host_header })
}

/// 中继地址规范化（保存到配置里的展示形式）。
pub fn normalize_relay(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    let s = s.strip_suffix("/relay").unwrap_or(s);
    s.to_string()
}

/// 中继对应的网页源（ws→http / wss→https），用于拼外网链接 `https://中继/#配对码`。
pub fn relay_origin(raw: &str) -> String {
    let s = normalize_relay(raw);
    if let Some(rest) = s.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = s.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        s
    }
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析 {host} 失败：{e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("解析 {host} 没有结果"));
    }
    let mut last = String::new();
    for a in addrs {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(s) => return Ok(s),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("连接 {host}:{port} 失败：{last}"))
}

fn tls_wrap(host: &str, tcp: TcpStream) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>, String> {
    use std::sync::Once;
    static TLS_INIT: Once = Once::new();
    TLS_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let mut roots = rustls::RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    for c in loaded.certs {
        let _ = roots.add(c);
    }
    if roots.is_empty() {
        return Err("系统根证书为空，无法建立 wss 连接".into());
    }
    let cfg = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| "TLS 服务器名无效".to_string())?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(cfg), server_name).map_err(|e| format!("TLS: {e}"))?;
    Ok(rustls::StreamOwned::new(conn, tcp))
}

fn rand_key_b64() -> String {
    use base64::Engine as _;
    let mut k = [0u8; 16];
    let _ = getrandom::getrandom(&mut k);
    base64::engine::general_purpose::STANDARD.encode(k)
}

/// 作为客户端连接中继 WebSocket：`{relay}/agent?th={th}`。
pub fn connect_ws_client(raw_url: &str, timeout: Duration) -> Result<Arc<WsConn>, String> {
    let u = parse_relay_url(raw_url)?;
    let tcp = connect_tcp(&u.host, u.port, timeout)?;
    let _ = tcp.set_read_timeout(Some(timeout));
    let mut path = u.path.clone();
    if path.is_empty() {
        path = "/".into();
    }
    let key = rand_key_b64();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        host = u.host_header
    );
    let mut sock = if u.tls {
        let mut s = tls_wrap(&u.host, tcp)?;
        s.write_all(req.as_bytes()).map_err(|e| format!("TLS 握手/发送失败：{e}"))?;
        s.flush().ok();
        Sock::Tls(Box::new(s))
    } else {
        let mut s = tcp;
        s.write_all(req.as_bytes()).map_err(|e| format!("发送握手请求失败：{e}"))?;
        s.flush().ok();
        Sock::Plain(s)
    };
    let head = read_http_head(&mut sock)?;
    let (first, _) = parse_http_head(&head);
    if !first.contains(" 101") {
        return Err(format!("中继拒绝了 WebSocket 握手：{}", first.trim()));
    }
    Ok(WsConn::new(sock, true, Duration::from_millis(20)))
}

pub fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}