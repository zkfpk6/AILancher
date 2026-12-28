//! 应用程序自身运行日志：写入 `logs/app.log`，便于定位启动、模板同步、部署与更新问题。
//! 单文件超过 4 MB 自动轮转为 `app.log.1`，线程安全、失败静默不影响主流程。

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG_FILE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
const MAX_BYTES: u64 = 4 * 1024 * 1024;

fn cell() -> &'static Mutex<Option<PathBuf>> {
    LOG_FILE.get_or_init(|| Mutex::new(None))
}

pub fn init(path: PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    *cell().lock().unwrap() = Some(path);
}

pub fn path() -> Option<PathBuf> {
    cell().lock().ok().and_then(|g| g.clone())
}

fn local_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

pub fn write(level: &str, msg: &str) {
    let line = format!("[{}] [{level}] [{}] {msg}\n", local_stamp(), std::thread::current().name().unwrap_or("main"));
    let Ok(mut guard) = cell().lock() else { return };
    let Some(path) = guard.as_mut() else { return };
    if let Ok(meta) = std::fs::metadata(&*path) {
        if meta.len() > MAX_BYTES {
            let _ = std::fs::rename(&*path, path.with_extension("log.1"));
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&*path) {
        let _ = f.write_all(line.as_bytes());
    }
    // 同时打到 stderr，方便开发/命令行调试时直接看到。
    let _ = std::io::stderr().write_all(line.as_bytes());
}

pub fn info(msg: impl AsRef<str>) {
    write("INFO", msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    write("WARN", msg.as_ref());
}

pub fn error(msg: impl AsRef<str>) {
    write("ERROR", msg.as_ref());
}

/// 安装 panic hook，把崩溃位置与消息写入应用日志。
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let mut s = String::new();
        let _ = write!(s, "panic at {loc}: {info}");
        error(s);
        prev(info);
    }));
}