//! HTTP 客户端（基于系统 WinHTTP，无额外运行时代理依赖）。
//! 支持代理模式（system / direct / custom）、GitHub Token、超时与可中止的流式下载。

#![allow(dead_code)]

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Networking::WinHttp::*;
use windows::core::PCWSTR;

use crate::models::AppSettings;
use crate::winutil::{hkcu_read_dword, hkcu_read_string, wide_null};

#[derive(Clone, Debug, Default)]
pub struct HttpResp {
    pub status: u32,
    pub body: Vec<u8>,
    pub content_type: String,
    /// GitHub 响应头 `X-OAuth-Scopes`（Classic Token 的权限列表；细粒度 Token 通常为空）。
    pub oauth_scopes: String,
}

/// 任意 GitHub API 请求在未配置 Token 时触发限流，UI 层据此引导用户去设置里填写 Token。
static GITHUB_TOKEN_GUIDE: AtomicBool = AtomicBool::new(false);

pub fn take_github_token_guidance() -> bool {
    GITHUB_TOKEN_GUIDE.swap(false, Ordering::SeqCst)
}

fn mark_github_token_guidance() {
    GITHUB_TOKEN_GUIDE.store(true, Ordering::SeqCst);
}

impl HttpResp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

struct WinHandle(*mut std::ffi::c_void);
impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { let _ = WinHttpCloseHandle(self.0); }
        }
    }
}

#[derive(Clone)]
pub struct HttpClient {
    settings: AppSettings,
}

/// 解析 WinHTTP 用的命名代理（host:port，或 https=host:port;http=host:port 格式）。
fn pick_named_proxy(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/').to_string();
    if s.contains('=') {
        let mut https_entry = None;
        let mut http_entry = None;
        for part in s.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                let k = k.trim().to_lowercase();
                let v = v.trim().to_string();
                if k == "https" {
                    https_entry = Some(v);
                } else if k == "http" {
                    http_entry = Some(v);
                }
            }
        }
        if let Some(v) = https_entry.or(http_entry) {
            return strip_scheme(&v);
        }
    }
    strip_scheme(&s)
}

fn strip_scheme(s: &str) -> String {
    let t = s.trim();
    for p in ["http://", "https://", "socks5://", "socks5h://"] {
        if let Some(rest) = t.strip_prefix(p) {
            return rest.trim_end_matches('/').to_string();
        }
    }
    t.trim_end_matches('/').to_string()
}

/// 解析代理设置 → `(access_type, proxy_name, proxy_bypass)`。
fn resolve_proxy(settings: &AppSettings, url: &str) -> (WINHTTP_ACCESS_TYPE, Option<String>, String) {
    // 回环地址永远直连（与 C# BypassProxyOnLocal 一致）
    let lower = url.to_lowercase();
    let loopback = lower.contains("://127.") || lower.contains("://localhost") || lower.contains("://[::1]");
    if loopback {
        return (WINHTTP_ACCESS_TYPE_NO_PROXY, None, String::new());
    }
    let mode = settings.proxy_mode.trim().to_lowercase();
    match mode.as_str() {
        "off" | "direct" | "none" => (WINHTTP_ACCESS_TYPE_NO_PROXY, None, String::new()),
        "custom" => {
            let raw = settings.proxy_url.as_deref().unwrap_or("").trim();
            if raw.is_empty() {
                (WINHTTP_ACCESS_TYPE_NO_PROXY, None, String::new())
            } else {
                (WINHTTP_ACCESS_TYPE_NAMED_PROXY, Some(pick_named_proxy(raw)), "localhost,127.0.0.1".into())
            }
        }
        _ => {
            // system：读取 IE / 系统代理注册表（WinHTTP 默认代理与之一致或更准）
            let ie = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
            if hkcu_read_dword(ie, "ProxyEnable") == Some(1) {
                if let Some(server) = hkcu_read_string(ie, "ProxyServer") {
                    if !server.trim().is_empty() {
                        let bypass = hkcu_read_string(ie, "ProxyOverride")
                            .unwrap_or_default()
                            .replace(';', ",");
                        return (
                            WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                            Some(pick_named_proxy(&server)),
                            format!("{bypass},localhost,127.0.0.1"),
                        );
                    }
                }
            }
            // 环境变量兜底（HTTPS_PROXY / HTTP_PROXY）
            let envp = std::env::var("HTTPS_PROXY")
                .or_else(|_| std::env::var("https_proxy"))
                .or_else(|_| std::env::var("HTTP_PROXY"))
                .unwrap_or_default();
            if !envp.trim().is_empty() {
                return (
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    Some(pick_named_proxy(&envp)),
                    "localhost,127.0.0.1".into(),
                );
            }
            (WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, None, "localhost,127.0.0.1".into())
        }
    }
}

fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let rest = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(crate::tf!("只支持 http/https 链接：{url}"));
    };
    let (hostport, path) = match rest.1.find('/') {
        Some(i) => (&rest.1[..i], &rest.1[i..]),
        None => (rest.1, "/"),
    };
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    if hostport.is_empty() {
        return Err(crate::tf!("链接缺少主机名：{url}"));
    }
    let secure = rest.0;
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if hostport.starts_with('[') {
        match hostport.find(']') {
            Some(end) => {
                let h = hostport[1..end].to_string();
                let p = hostport[end + 1..]
                    .strip_prefix(':')
                    .and_then(|x| x.parse::<u16>().ok())
                    .unwrap_or(default_port);
                (h, p)
            }
            None => return Err(crate::tf!("IPv6 地址格式错误：{hostport}")),
        }
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() {
            (h.to_string(), p.parse::<u16>().map_err(|_| crate::i18n::tr("端口无效").to_string())?)
        } else {
            (hostport.to_string(), default_port)
        }
    } else {
        (hostport.to_string(), default_port)
    };
    Ok((secure, host, port, path.to_string()))
}

fn header_str(buf: Vec<u8>) -> String {
    String::from_utf16_lossy(&buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>())
        .trim_end_matches('\0')
        .trim()
        .to_string()
}

impl HttpClient {
    pub fn new(settings: &AppSettings) -> Self {
        Self { settings: settings.clone() }
    }

    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    pub fn github(&self, url: &str, accept: &str, timeout_ms: u32) -> Result<HttpResp, String> {
        let mut headers = vec![
            ("Accept".to_string(), accept.to_string()),
            ("User-Agent".to_string(), "AILancher-Rust".to_string()),
            ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
        ];
        let token = self.settings.github_token.as_deref().unwrap_or("").trim();
        if !token.is_empty() && url.to_lowercase().starts_with("https://api.github.com/") {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        let resp = self.request("GET", url, timeout_ms, &headers, None)?;
        if token.is_empty()
            && url.to_lowercase().starts_with("https://api.github.com/")
            && matches!(resp.status, 403 | 429)
        {
            mark_github_token_guidance();
        }
        Ok(resp)
    }

    pub fn get(&self, url: &str, timeout_ms: u32) -> Result<HttpResp, String> {
        let headers = vec![("User-Agent".to_string(), "AILancher-Rust".to_string())];
        self.request("GET", url, timeout_ms, &headers, None)
    }

    /// 绕过 GitHub 镜像改写的 GET（用于逐项测试镜像站本身，避免测试请求又被改写）。
    pub fn get_raw(&self, url: &str, timeout_ms: u32) -> Result<HttpResp, String> {
        let headers = vec![("User-Agent".to_string(), "AILancher-Rust".to_string())];
        self.request_raw("GET", url, timeout_ms, &headers, None)
    }

    pub fn post_json(&self, url: &str, body: &[u8], timeout_ms: u32, extra: &[(String, String)]) -> Result<HttpResp, String> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), "AILancher-Rust".to_string()),
        ];
        headers.extend(extra.iter().cloned());
        self.request("POST", url, timeout_ms, &headers, Some(body))
    }

    /// 统一请求入口：启用 GitHub 镜像站时，对 GitHub URL 按配置顺序依次尝试镜像，
    /// 失败（网络错误或非 2xx）自动回退下一个镜像，最后回退直连。
    /// 走镜像时移除 Authorization，避免把 GitHub Token 泄露给第三方镜像站。
    pub fn request(
        &self,
        method: &str,
        url: &str,
        timeout_ms: u32,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<HttpResp, String> {
        let candidates = crate::mirror::candidates(
            self.settings.github_mirror_enabled,
            &self.settings.github_mirrors,
            url,
        );
        let last_idx = candidates.len().saturating_sub(1);
        let mut last_err = String::new();
        for (idx, cand) in candidates.iter().enumerate() {
            let via_mirror = cand != url;
            let call_headers: Vec<(String, String)> = if via_mirror {
                headers
                    .iter()
                    .filter(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
                    .cloned()
                    .collect()
            } else {
                headers.to_vec()
            };
            match self.request_raw(method, cand, timeout_ms, &call_headers, body) {
                Ok(resp) => {
                    if resp.ok() || idx == last_idx {
                        return Ok(resp);
                    }
                    last_err = crate::tf!("HTTP {}", resp.status);
                }
                Err(e) => {
                    if idx == last_idx {
                        return Err(e);
                    }
                    last_err = e;
                }
            }
        }
        Err(if last_err.is_empty() {
            crate::i18n::tr("网络请求失败").to_string()
        } else {
            last_err
        })
    }

    fn request_raw(
        &self,
        method: &str,
        url: &str,
        timeout_ms: u32,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<HttpResp, String> {
        let (secure, host, port, path) = parse_url(url)?;
        let (access, proxy_name, proxy_bypass) = resolve_proxy(&self.settings, url);
        let agent = wide_null("AILancher-Rust/1.0");
        let pn = proxy_name.as_deref().map(wide_null);
        let pb = wide_null(&proxy_bypass);
        unsafe {
            let hsession = WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                access,
                pn.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
                if proxy_bypass.is_empty() { PCWSTR::null() } else { PCWSTR(pb.as_ptr()) },
                0,
            );
            if hsession.is_null() {
                return Err(crate::tf!("WinHttpOpen 失败：{}", std::io::Error::last_os_error()));
            }
            let session = WinHandle(hsession);
            let t = timeout_ms.min(i32::MAX as u32) as i32;
            let _ = WinHttpSetTimeouts(hsession, t.min(15_000), t, t, t);
            let whost = wide_null(&host);
            let hconnect = WinHttpConnect(hsession, PCWSTR(whost.as_ptr()), port, 0);
            if hconnect.is_null() {
                return Err(crate::tf!("WinHttpConnect({host}) 失败：{}", std::io::Error::last_os_error()));
            }
            let conn = WinHandle(hconnect);
            let verb = wide_null(method);
            let wpath = wide_null(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let hreq = WinHttpOpenRequest(
                hconnect,
                PCWSTR(verb.as_ptr()),
                PCWSTR(wpath.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            );
            if hreq.is_null() {
                return Err(crate::tf!("WinHttpOpenRequest 失败：{}", std::io::Error::last_os_error()));
            }
            let req = WinHandle(hreq);
            for (k, v) in headers {
                // 必须逐条添加：WinHTTP 对一次传入的多行头文本用 ADD|REPLACE 时，
                // 后面的 Authorization 等字段可能被丢弃，导致带 Token 请求仍以匿名身份发出（只剩 60 次/小时）。
                let line = format!("{k}: {v}\r\n");
                let wline = wide_null(&line);
                // windows crate 的封装会把切片长度原样传给 WinHTTP；若把末尾 NUL 也计入长度，
                // WinHTTP 会认为头字段非法并静默忽略（Authorization / Accept 全部丢失）。
                let _ = WinHttpAddRequestHeaders(hreq, &wline[..wline.len() - 1], WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE);
            }
            let body_len = body.map(|b| b.len()).unwrap_or(0);
            let body_ptr = body.map(|b| b.as_ptr() as *const std::ffi::c_void);
            if WinHttpSendRequest(hreq, None, body_ptr, body_len as u32, body_len as u32, 0).is_err() {
                return Err(crate::tf!("网络请求发送失败（{host}）：{}", std::io::Error::last_os_error()));
            }
            if let Err(e) = WinHttpReceiveResponse(hreq, std::ptr::null_mut()) {
                return Err(crate::tf!("等待响应失败：{e}"));
            }
            let mut status = 0u32;
            let mut status_len = 4u32;
            WinHttpQueryHeaders(
                hreq,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .ok();
            let content_type = query_string_header(hreq, WINHTTP_QUERY_CONTENT_TYPE);
            let oauth_scopes = query_named_header(hreq, "X-OAuth-Scopes");
            let mut out = Vec::with_capacity(64 * 1024);
            loop {
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(hreq, &mut avail)
                    .map_err(|e| crate::tf!("读取响应长度失败：{e}"))?;
                if avail == 0 {
                    break;
                }
                let want = (avail as usize).min(256 * 1024);
                let old_len = out.len();
                out.resize(old_len + want, 0);
                let mut read_n = 0u32;
                WinHttpReadData(hreq, out.as_mut_ptr().add(old_len) as *mut _, want as u32, &mut read_n)
                    .map_err(|e| crate::tf!("读取响应失败：{e}"))?;
                out.truncate(old_len + read_n as usize);
                if read_n == 0 {
                    break;
                }
                if out.len() > 64 * 1024 * 1024 {
                    return Err(crate::i18n::tr("响应过大（>64MB），已中断").into());
                }
            }
            drop(session);
            drop(conn);
            Ok(HttpResp { status, body: out, content_type, oauth_scopes })
        }
    }

    /// 流式下载到指定文件，支持 `cancel` 中止与进度回调。
    /// 启用镜像站时优先走镜像，失败或非 2xx 自动回退下一个镜像与直连；用户取消时立即停止。
    pub fn download(
        &self,
        url: &str,
        dest: &Path,
        timeout_ms: u32,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<(), String> {
        self.download_traced(url, dest, timeout_ms, cancel, progress, &|_| {})
    }

    /// 与 [`download`](Self::download) 相同，但每次真正发起请求前会回调 `on_try(实际请求地址)`，
    /// 用于在下载窗口里显示真实走的镜像地址（而不是只显示原始 GitHub 地址）。
    pub fn download_traced(
        &self,
        url: &str,
        dest: &Path,
        timeout_ms: u32,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, Option<u64>),
        on_try: &dyn Fn(&str),
    ) -> Result<(), String> {
        // 先校验 URL 格式，保证非法链接即使处于取消状态也返回格式错误。
        let _ = parse_url(url)?;
        let candidates = crate::mirror::candidates(
            self.settings.github_mirror_enabled,
            &self.settings.github_mirrors,
            url,
        );
        let mut last_err = String::new();
        for cand in candidates {
            if cancel.load(Ordering::Relaxed) {
                return Err(crate::i18n::tr("已取消下载").into());
            }
            on_try(&cand);
            match self.download_raw(&cand, dest, timeout_ms, cancel, progress) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(e);
                    }
                    last_err = e;
                }
            }
        }
        Err(if last_err.is_empty() {
            crate::i18n::tr("下载失败").to_string()
        } else {
            last_err
        })
    }

    fn download_raw(
        &self,
        url: &str,
        dest: &Path,
        timeout_ms: u32,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<(), String> {
        let (secure, host, port, path) = parse_url(url)?;
        let (access, proxy_name, proxy_bypass) = resolve_proxy(&self.settings, url);
        let agent = wide_null("AILancher-Rust/1.0");
        let pn = proxy_name.as_deref().map(wide_null);
        let pb = wide_null(&proxy_bypass);
        unsafe {
            let hsession = WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                access,
                pn.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
                if proxy_bypass.is_empty() { PCWSTR::null() } else { PCWSTR(pb.as_ptr()) },
                0,
            );
            if hsession.is_null() {
                return Err(crate::tf!("WinHttpOpen 失败：{}", std::io::Error::last_os_error()));
            }
            let session = WinHandle(hsession);
            let t = timeout_ms.min(i32::MAX as u32) as i32;
            let _ = WinHttpSetTimeouts(hsession, 15_000, t, t, 60_000);
            let whost = wide_null(&host);
            let hconnect = WinHttpConnect(hsession, PCWSTR(whost.as_ptr()), port, 0);
            if hconnect.is_null() {
                return Err(crate::tf!("WinHttpConnect({host}) 失败：{}", std::io::Error::last_os_error()));
            }
            let conn = WinHandle(hconnect);
            let verb = wide_null("GET");
            let wpath = wide_null(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let hreq = WinHttpOpenRequest(
                hconnect,
                PCWSTR(verb.as_ptr()),
                PCWSTR(wpath.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            );
            if hreq.is_null() {
                return Err(crate::tf!("WinHttpOpenRequest 失败：{}", std::io::Error::last_os_error()));
            }
            let req = WinHandle(hreq);
            let ua = wide_null("User-Agent: AILancher-Rust\r\nAccept: */*\r\n");
            let _ = WinHttpAddRequestHeaders(hreq, &ua, WINHTTP_ADDREQ_FLAG_ADD);
            if WinHttpSendRequest(hreq, None, None, 0, 0, 0).is_err() {
                return Err(crate::tf!("下载请求发送失败：{}", std::io::Error::last_os_error()));
            }
            WinHttpReceiveResponse(hreq, std::ptr::null_mut())
                .map_err(|e| crate::tf!("下载响应失败：{e}"))?;
            let mut status = 0u32;
            let mut status_len = 4u32;
            WinHttpQueryHeaders(
                hreq,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut status_len,
                std::ptr::null_mut(),
            )
            .ok();
            if !(200..300).contains(&status) {
                return Err(crate::tf!("下载返回 HTTP {status}"));
            }
            // Content-Length（可选）
            let clen_str = query_string_header(hreq, WINHTTP_QUERY_CONTENT_LENGTH);
            let total: Option<u64> = clen_str.parse::<u64>().ok();

            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // 不能直接用 dest.with_extension("part")：缓存层传进来的 dest 已经是
            // `xxx.zip.<pid>.part`，with_extension 会得到同一个路径，随后 rename(tmp, dest)
            // 变成“把文件改名成自己”，Windows 上会报系统找不到指定的文件。
            // 这里始终生成一个独立的临时名，下载完成后再原子改名到 dest。
            let tmp = {
                let name = dest
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "download.bin".into());
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                dest.with_file_name(format!("{name}.http-{}-{stamp}", std::process::id()))
            };
            let mut file = File::create(&tmp).map_err(|e| crate::tf!("创建临时文件失败：{e}"))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut received = 0u64;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(crate::i18n::tr("已取消下载").into());
                }
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(hreq, &mut avail)
                    .map_err(|e| crate::tf!("查询下载数据失败：{e}"))?;
                if avail == 0 {
                    break;
                }
                let want = (avail as usize).min(buf.len());
                let mut read_n = 0u32;
                WinHttpReadData(hreq, buf.as_mut_ptr() as *mut _, want as u32, &mut read_n)
                    .map_err(|e| crate::tf!("读取下载数据失败：{e}"))?;
                if read_n == 0 {
                    break;
                }
                file.write_all(&buf[..read_n as usize])
                    .map_err(|e| crate::tf!("写入文件失败：{e}"))?;
                received += read_n as u64;
                progress(received, total);
            }
            drop(file);
            drop(session);
            drop(conn);
            std::fs::rename(&tmp, dest).or_else(|_| {
                let _ = std::fs::remove_file(dest);
                std::fs::rename(&tmp, dest)
            }).map_err(|e| crate::tf!("替换目标文件失败：{e}"))?;
            Ok(())
        }
    }
}

unsafe fn query_string_header(hreq: *mut std::ffi::c_void, info: u32) -> String {
    let mut len = 0u32;
    let r = unsafe { WinHttpQueryHeaders(hreq, info, PCWSTR::null(), None, &mut len, std::ptr::null_mut()) };
    let _ = r;
    if len < 2 || len > 8192 {
        return String::new();
    }
    let mut buf = vec![0u8; len as usize];
    let ok = unsafe {
        WinHttpQueryHeaders(hreq, info, PCWSTR::null(), Some(buf.as_mut_ptr() as *mut _), &mut len, std::ptr::null_mut())
    };
    if ok.is_err() {
        return String::new();
    }
    header_str(buf)
}

unsafe fn query_named_header(hreq: *mut std::ffi::c_void, name: &str) -> String {
    unsafe {
        let wname = wide_null(name);
        let mut len = 0u32;
        let _ = WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_CUSTOM,
            PCWSTR(wname.as_ptr()),
            None,
            &mut len,
            std::ptr::null_mut(),
        );
        if len < 2 || len > 8192 {
            return String::new();
        }
        let mut buf = vec![0u8; len as usize];
        let ok = WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_CUSTOM,
            PCWSTR(wname.as_ptr()),
            Some(buf.as_mut_ptr() as *mut _),
            &mut len,
            std::ptr::null_mut(),
        );
        if ok.is_err() {
            return String::new();
        }
        header_str(buf)
    }
}
