//! 所有路径都从程序自身位置推导，不硬编码盘符，绿色可移动。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct AppPaths {
    exe_dir: PathBuf,
}

impl AppPaths {
    /// 以当前可执行文件所在目录为根。
    pub fn from_exe() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
        let dir = exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self { exe_dir: dir }
    }

    /// 指定根目录（测试 / 便携部署用）。
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { exe_dir: dir.into() }
    }

    pub fn exe_dir(&self) -> &Path {
        &self.exe_dir
    }

    pub fn ui_dir(&self) -> PathBuf {
        self.exe_dir.join("ui")
    }
    pub fn config_dir(&self) -> PathBuf {
        self.exe_dir.join("config")
    }
    pub fn data_dir(&self) -> PathBuf {
        self.exe_dir.join("data")
    }
    pub fn log_dir(&self) -> PathBuf {
        self.exe_dir.join("logs")
    }

    /// 服务原图标缓存（按服务 id 存 PNG）与取色结果（data/logos）。
    pub fn logos_dir(&self) -> PathBuf {
        self.data_dir().join("logos")
    }

    /// 服务定义目录：每个服务一个 JSON，放进新文件即被发现，删掉即消失。
    pub fn services_dir(&self) -> PathBuf {
        self.config_dir().join("services")
    }

    /// 服务模板（Schema）目录：可被多个服务实例复用的蓝图，不直接显示在服务列表。
    pub fn schemas_dir(&self) -> PathBuf {
        self.config_dir().join("schemas")
    }

    /// 旧版单文件服务定义（仅作兼容保留）。
    pub fn services_file(&self) -> PathBuf {
        self.config_dir().join("services.json")
    }

    pub fn release_notes_file(&self) -> PathBuf {
        self.config_dir().join("release-notes.json")
    }

    /// 可选硬件资料库：补充 WMI 读不到的静态参数。
    pub fn hardware_db_file(&self) -> PathBuf {
        self.config_dir().join("hardware-db.json")
    }

    /// 用户改过的参数值 / 自定义参数 / 启用状态，独立存放，升级不丢。
    pub fn overrides_file(&self) -> PathBuf {
        self.data_dir().join("overrides.json")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.data_dir().join("settings.json")
    }

    /// 采样历史按天分文件保存在 data/sample-history/YYYY-MM-DD.jsonl。
    pub fn sample_history_dir(&self) -> PathBuf {
        self.data_dir().join("sample-history")
    }

    pub fn legacy_sample_history_file(&self) -> PathBuf {
        self.data_dir().join("sample-history.jsonl")
    }

    pub fn ui_entry(&self) -> PathBuf {
        self.ui_dir().join("index.html")
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        for dir in [
            self.data_dir(),
            self.log_dir(),
            self.services_dir(),
            self.schemas_dir(),
            self.logos_dir(),
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}
