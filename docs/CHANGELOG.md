# AILancher Rust 版更新日志（仅保留最新版本）

> 规则：本地只保留最新版本的更新日志与发布说明（当前 v2.2.0）；新版本发布时同步更新本文件、`docs/versions/v<版本>.md`、`config/release-notes.json` 与 Cargo 版本，并清理旧版本文档与旧构建产物。

## v2.2.0（2026-12-30）

- 进程页改为全量进程列表（去掉各维度 Top 40 裁剪），表头显示「进程 N 个」，新增搜索（进程名 / PID / 服务 / 可执行文件）与匹配计数，空态区分无数据与无匹配。
- 手机端 `service-save` 拒绝写入 `path` / `folder` 字段：电脑本机路径在手机端只读。
- 手机控制通道补齐：`hardware`（含 force 重新采集）、`history` / `history-day` / `history-clear`、`versions`、`progress`、`stop-all`、`service-delete`、`config-read` / `config-save`（JSON 校验 + 自动 `.bak` 备份）。
- `service-detail` 补充 `update.installing`、生效命令行、程序 / 工作目录、当前配置等字段。
- 补齐对应 i18n 中英文文案；`docs/08_根因与防复发.md` 新增 3 项根因与对策。
- 配合 Android 2.2.0 在 MuMu 模拟器 + 测试实例上完成手机端全流程联调（服务详情 / 配置编辑保存 / 版本列表 / 硬件信息 / 采样历史 / 全量进程搜索 / 中英文切换）。
