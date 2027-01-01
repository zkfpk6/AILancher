//! 模板 / 实例目录的外部变化监听（F-07 热刷新）。
//!
//! 用户手改 `config/schemas/*.json`、`config/services/*.json`，或用其它工具替换模板后，应用要在不重启的
//! 情况下重新加载定义。这里用「目录指纹 + 两拍稳定」的轮询实现：不引入文件系统监听依赖，跨盘符和
//! 网络盘也照样能用；连续两次采样指纹一致才认定一次稳定改动，避免读到编辑器写到一半的文件。

use std::time::{Duration, Instant};

use ail_core::paths::AppPaths;

/// 采样最小间隔。主节拍 1s，正常情况每个节拍采样一次目录（只做一次枚举，不读内容）。
const SAMPLE: Duration = Duration::from_millis(400);

pub struct DefsWatch {
    /// 上一次已知的指纹基线。
    base: u64,
    /// 已观察到一次、等待第二次确认的指纹。
    pending: Option<u64>,
    last: Instant,
    sample: Duration,
}

impl DefsWatch {
    pub fn new(paths: &AppPaths) -> Self {
        Self::with_sample(paths, SAMPLE)
    }

    pub fn with_sample(paths: &AppPaths, sample: Duration) -> Self {
        Self {
            base: ail_core::schemas::defs_fingerprint(paths),
            pending: None,
            last: Instant::now(),
            sample,
        }
    }

    /// 自身写盘（保存实例 / 同步模板 / 部署 / 保存模板）之后把基线对齐到当前状态，避免自我触发。
    pub fn resync(&mut self, paths: &AppPaths) {
        self.base = ail_core::schemas::defs_fingerprint(paths);
        self.pending = None;
    }

    /// 每个节拍调用一次。返回 `true` 表示检测到一次稳定的外部改动，调用方应重新加载定义。
    ///
    /// `enabled = false`（弹窗打开、正在同步模板、正在部署）时只丢弃待确认状态，不读盘也不触发。
    pub fn poll(&mut self, paths: &AppPaths, enabled: bool) -> bool {
        if self.last.elapsed() < self.sample {
            return false;
        }
        self.last = Instant::now();
        if !enabled {
            self.pending = None;
            return false;
        }
        let fp = ail_core::schemas::defs_fingerprint(paths);
        if fp == self.base {
            self.pending = None;
            return false;
        }
        if self.pending == Some(fp) {
            self.base = fp;
            self.pending = None;
            return true;
        }
        self.pending = Some(fp);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp_paths(tag: &str) -> AppPaths {
        let dir = std::env::temp_dir().join(format!("ail_watch_{tag}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("config").join("schemas")).unwrap();
        fs::create_dir_all(dir.join("config").join("services")).unwrap();
        AppPaths::with_dir(dir)
    }

    /// 外部改动要「两拍一致」才触发，第一拍只记录。
    #[test]
    fn fires_only_after_two_stable_samples() {
        let paths = tmp_paths("stable");
        let mut w = DefsWatch::with_sample(&paths, Duration::ZERO);
        fs::write(paths.schemas_dir().join("demo.json"), "{\"id\":\"demo\"}").unwrap();
        assert!(!w.poll(&paths, true), "第一拍只应记录待确认指纹");
        assert!(w.poll(&paths, true), "第二拍指纹一致才触发重载");
        assert!(!w.poll(&paths, true), "同一状态不得重复触发");
        let _ = fs::remove_dir_all(paths.exe_dir());
    }

    /// 门关闭（弹窗/同步/部署中）时不触发，且不得把改动算成已完成。
    #[test]
    fn gate_blocks_and_keeps_pending_clean() {
        let paths = tmp_paths("gate");
        let mut w = DefsWatch::with_sample(&paths, Duration::ZERO);
        fs::write(paths.services_dir().join("svc.json"), "{\"id\":\"svc\"}").unwrap();
        assert!(!w.poll(&paths, false));
        assert!(!w.poll(&paths, false));
        assert!(!w.poll(&paths, true), "门打开第一拍只记录");
        assert!(w.poll(&paths, true), "门关闭期间的改动在门打开后仍要生效");
        let _ = fs::remove_dir_all(paths.exe_dir());
    }

    /// 自身写盘后 resync，不得立刻自我触发。
    #[test]
    fn resync_absorbs_own_writes() {
        let paths = tmp_paths("resync");
        let mut w = DefsWatch::with_sample(&paths, Duration::ZERO);
        assert!(!w.poll(&paths, true));
        fs::write(paths.schemas_dir().join("x.json"), "{\"id\":\"x\"}").unwrap();
        w.resync(&paths);
        assert!(!w.poll(&paths, true));
        assert!(!w.poll(&paths, true));
        fs::write(paths.schemas_dir().join("x.json"), "{\"id\":\"x\",\"name\":\"y\"}").unwrap();
        assert!(!w.poll(&paths, true));
        assert!(w.poll(&paths, true));
        let _ = fs::remove_dir_all(paths.exe_dir());
    }

    /// 只改实例目录也要触发（模板没变但用户改了路径）。
    #[test]
    fn instance_dir_change_triggers() {
        let paths = tmp_paths("inst");
        let mut w = DefsWatch::with_sample(&paths, Duration::ZERO);
        fs::write(paths.schemas_dir().join("t.json"), "{\"id\":\"t\"}").unwrap();
        assert!(!w.poll(&paths, true));
        assert!(w.poll(&paths, true));
        fs::write(paths.services_dir().join("t.json"), "{\"id\":\"t\",\"schema\":\"t\"}").unwrap();
        assert!(!w.poll(&paths, true));
        assert!(w.poll(&paths, true));
        let _ = fs::remove_dir_all(paths.exe_dir());
    }
}
