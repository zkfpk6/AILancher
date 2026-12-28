//! 展示用的格式化工具。

use ail_core::runner::SvcState;

pub fn gb(v: u64) -> f64 {
    v as f64 / 1_073_741_824.0
}

pub fn mb(v: u64) -> f64 {
    v as f64 / 1_048_576.0
}

/// 速率（bytes/s）。
pub fn rate(b: f64) -> String {
    if b >= 1_073_741_824.0 {
        format!("{:.2} GB/s", b / 1_073_741_824.0)
    } else if b >= 1_048_576.0 {
        format!("{:.1} MB/s", b / 1_048_576.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB/s", b / 1024.0)
    } else {
        format!("{:.0} B/s", b)
    }
}

/// 容量。
pub fn size(b: u64) -> String {
    if b >= 1_073_741_824 {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    } else if b >= 1_048_576 {
        format!("{:.0} MB", b as f64 / 1_048_576.0)
    } else if b >= 1024 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

pub fn uptime(secs: f64) -> String {
    let s = secs as u64;
    let d = s / 86_400;
    let h = (s % 86_400) / 3600;
    let m = (s % 3600) / 60;
    if d > 0 {
        ail_core::tf!("{d} 天 {h} 小时")
    } else if h > 0 {
        ail_core::tf!("{h} 小时 {m} 分")
    } else {
        ail_core::tf!("{m} 分钟")
    }
}

pub fn state_label(state: SvcState) -> &'static str {
    match state {
        SvcState::Stopped => ail_core::i18n::tr("已停止"),
        SvcState::Starting => ail_core::i18n::tr("启动中"),
        SvcState::Running => ail_core::i18n::tr("运行中"),
        SvcState::Stopping => ail_core::i18n::tr("停止中"),
        SvcState::Error => ail_core::i18n::tr("异常"),
    }
}
