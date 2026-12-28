//! 日志保留（对应现役 `LogRetention.cs`）。
//!
//! 清理 logs 目录里超过保留天数的文件（默认 30 天），不递归子目录。

use std::path::Path;
use std::time::{Duration, SystemTime};

/// 删除 `dir` 下最后修改时间早于 `days` 天前的文件，返回删除数量。
pub fn purge(dir: &Path, days: i32) -> usize {
    let days = if days <= 0 { 30 } else { days };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(days as u64 * 86_400))
    else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if !md.is_file() {
            continue;
        }
        let Ok(t) = md.modified() else { continue };
        if t < cutoff && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}
