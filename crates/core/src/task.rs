//! 后台任务事件：部署 / 更新安装向界面提供实时的阶段、下载进度与命令输出详情。

#[derive(Clone, Debug)]
pub enum TaskEvent {
    /// 阶段变化。`percent` 为 `Some(0..=100)` 时是确定进度，`None` 表示耗时未知的步骤。
    Stage { text: String, percent: Option<f32> },
    /// 下载进度（字节）。`total` 未知时传 `None` / 0。
    Progress { done: u64, total: Option<u64> },
    /// 命令详情或控制台输出的一行文本。
    Log(String),
}