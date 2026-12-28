//! 下载缓存：所有下载先落到程序目录 `cache/downloads/`，安装成功后由调用方删除。
//!
//! 文件名由「缓存键 + 安全的原文件名」组成，缓存键由调用方用 URL、版本号、资产名与大小等
//! 稳定字段生成；命中缓存时校验文件大小（已知时），损坏或大小不符的缓存会被删除并重新下载。
//! 下载过程写入 `.part` 临时文件，完整结束后原子重命名，避免半成品被误当成缓存。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::http::HttpClient;

/// 程序目录下的下载缓存目录：`<程序目录>/cache/downloads`。
pub fn downloads_dir(app_dir: &Path) -> PathBuf {
    app_dir.join("cache").join("downloads")
}

/// 计算稳定缓存键（FNV-1a 64 位，跨进程一致）。
pub fn key(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            h ^= 0xff;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for b in part.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

fn safe_file_name(name: &str) -> String {
    let base = name
        .split(['/', '\\'])
        .next_back()
        .unwrap_or(name)
        .split('?')
        .next()
        .unwrap_or(name)
        .trim();
    let mut out = String::new();
    for ch in base.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let out = out.trim_matches(['.', ' ']).to_string();
    if out.is_empty() {
        return "download.bin".into();
    }
    if out.chars().count() > 120 {
        let ext = Path::new(&out)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let keep = 120usize.saturating_sub(ext.chars().count());
        let stem: String = out.chars().take(keep).collect();
        format!("{stem}{ext}")
    } else {
        out
    }
}

/// 计算缓存文件完整路径：`<程序目录>/cache/downloads/<键>-<文件名>`。
pub fn cache_path(app_dir: &Path, key: &str, file_name: &str) -> PathBuf {
    downloads_dir(app_dir).join(format!("{key}-{}", safe_file_name(file_name)))
}

#[derive(Debug, Clone)]
pub struct CachedDownload {
    pub path: PathBuf,
    pub from_cache: bool,
    pub size: u64,
}

/// 判断缓存是否可用：文件存在、非空；若已知期望大小则必须完全一致。
fn valid_cache_size(path: &Path, expected_size: u64) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    if len == 0 {
        return None;
    }
    if expected_size > 0 && len != expected_size {
        return None;
    }
    Some(len)
}

/// 先查缓存，未命中再下载到程序目录缓存；返回缓存文件路径与是否命中缓存。
///
/// 下载失败或大小不符时不会留下半成品/损坏缓存；安装失败时缓存保留供重试，
/// 调用方只在安装成功后调用 [`remove_cached`]。
#[allow(clippy::too_many_arguments)]
pub fn download_cached(
    http: &HttpClient,
    app_dir: &Path,
    key: &str,
    file_name: &str,
    url: &str,
    expected_size: u64,
    timeout_ms: u32,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<CachedDownload, String> {
    download_cached_traced(
        http,
        app_dir,
        key,
        file_name,
        url,
        expected_size,
        timeout_ms,
        cancel,
        progress,
        &|_| {},
    )
}

/// 与 [`download_cached`] 相同；未命中缓存、真正发起下载时，每次尝试某个候选地址（镜像或直连）前
/// 回调 `on_try(实际请求地址)`，便于下载窗口展示真实使用的镜像地址与回退过程。
#[allow(clippy::too_many_arguments)]
pub fn download_cached_traced(
    http: &HttpClient,
    app_dir: &Path,
    key: &str,
    file_name: &str,
    url: &str,
    expected_size: u64,
    timeout_ms: u32,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, Option<u64>),
    on_try: &dyn Fn(&str),
) -> Result<CachedDownload, String> {
    let path = cache_path(app_dir, key, file_name);
    if let Some(len) = valid_cache_size(&path, expected_size) {
        let total = if expected_size > 0 { expected_size } else { len };
        progress(len, Some(total));
        return Ok(CachedDownload {
            path,
            from_cache: true,
            size: len,
        });
    }
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    let dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| downloads_dir(app_dir));
    fs::create_dir_all(&dir).map_err(|e| crate::tf!("创建下载缓存目录失败：{e}"))?;
    let part = path.with_file_name(format!(
        "{}.{}.part",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("download.bin"),
        std::process::id()
    ));
    let _ = fs::remove_file(&part);
    if let Err(e) = http.download_traced(url, &part, timeout_ms, cancel, progress, on_try) {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    let len = match fs::metadata(&part) {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => {
            let _ = fs::remove_file(&part);
            return Err(crate::i18n::tr("下载的文件为空").into());
        }
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(crate::tf!("读取下载文件失败：{e}"));
        }
    };
    if len == 0 {
        let _ = fs::remove_file(&part);
        return Err(crate::i18n::tr("下载的文件为空").into());
    }
    if expected_size > 0 && len != expected_size {
        let _ = fs::remove_file(&part);
        return Err(crate::tf!(
            "下载文件大小不匹配：期望 {} 字节，实际 {} 字节",
            expected_size,
            len
        ));
    }
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    if let Err(e) = fs::rename(&part, &path) {
        let _ = fs::remove_file(&part);
        return Err(crate::tf!("写入下载缓存失败：{e}"));
    }
    Ok(CachedDownload {
        path,
        from_cache: false,
        size: len,
    })
}

/// 安装成功后删除缓存文件（不存在时忽略）。
pub fn remove_cached(path: &Path) {
    if path.is_file() {
        let _ = fs::remove_file(path);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    fn settings_direct() -> crate::models::AppSettings {
        let mut s = crate::models::AppSettings::default();
        s.proxy_mode = "direct".into();
        s
    }

    fn spawn_server(payload: Vec<u8>) -> (String, Arc<AtomicUsize>, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_c = Arc::clone(&hits);
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_c.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                hits_c.fetch_add(1, Ordering::Relaxed);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}/a.bin"), hits, stop, handle)
    }

    fn tmp_app(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ail-cache-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn downloads_to_program_dir_then_reuses_cache_and_removes_after_success() {
        let app_dir = tmp_app("hit");
        let payload = vec![b'A'; 32 * 1024];
        let (url, hits, stop, handle) = spawn_server(payload.clone());
        let http = HttpClient::new(&settings_direct());
        let cancel = AtomicBool::new(false);
        let first = download_cached(
            &http,
            &app_dir,
            "key1",
            "pkg.zip",
            &url,
            payload.len() as u64,
            10_000,
            &cancel,
            &|_, _| {},
        )
        .unwrap();
        assert!(!first.from_cache);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert!(first.path.starts_with(downloads_dir(&app_dir)));
        assert_eq!(std::fs::read(&first.path).unwrap(), payload);

        // 第二次：命中缓存，不再发起网络请求。
        let second = download_cached(
            &http,
            &app_dir,
            "key1",
            "pkg.zip",
            &url,
            payload.len() as u64,
            10_000,
            &cancel,
            &|_, _| {},
        )
        .unwrap();
        assert!(second.from_cache);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(second.path, first.path);

        // 安装失败时不删除缓存。
        assert!(second.path.is_file());
        // 安装成功后删除缓存。
        remove_cached(&second.path);
        assert!(!second.path.exists());
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn cache_with_wrong_size_is_redownloaded() {
        let app_dir = tmp_app("size");
        let payload = vec![b'B'; 24 * 1024];
        let (url, hits, stop, handle) = spawn_server(payload.clone());
        let http = HttpClient::new(&settings_direct());
        let cancel = AtomicBool::new(false);
        let key = "key-size";
        let cached = cache_path(&app_dir, key, "pkg.zip");
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"broken").unwrap();

        let got = download_cached(
            &http,
            &app_dir,
            key,
            "pkg.zip",
            &url,
            payload.len() as u64,
            10_000,
            &cancel,
            &|_, _| {},
        )
        .unwrap();
        assert!(!got.from_cache);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(std::fs::read(&got.path).unwrap(), payload);
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&app_dir);
    }
}
