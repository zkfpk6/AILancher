# AILancher Rust 版更新日志（仅保留最新版本）

> 规则：本地只保留最新版本的更新日志与发布说明（当前 v2.5.1）；新版本发布时同步更新本文件、`docs/versions/v<版本>.md`、`config/release-notes.json` 与 Cargo 版本，并清理旧版本文档与旧构建产物。

## v2.5.1（2027-01-01）

- 模板/实例热刷新：外部改动 `config/schemas/*.json` 或 `config/services/*.json` 后自动重载定义，无需重启应用，并提示「模板或实例文件已变化，已自动重载」。此前界面与 README 一直写着会热刷新，代码里其实没有任何文件监听。
- 实现方式：`crates/core/src/schemas.rs` 新增 `dir_fingerprint` / `defs_fingerprint`（文件名+字节数+mtime 的 FNV-1a 指纹，不读内容）；`crates/app/src/defs_watch.rs` 用 400ms 采样、连续两拍指纹一致才触发，规避编辑器写一半被读走。
- 暂停与防自触发：弹窗打开、模板同步、部署进行中不采样；应用自身写盘后 `resync` 对齐基线，不会因为「保存实例」把自己再触一次。
- 运行中服务不受影响：重载只替换定义与界面，不动已启动进程（`reload_defs_keeps_running_process_alive`）。
- 文档：`02/03/04/05` 同步 F-07 热刷新条目与 `ADR-033`，`08_根因与防复发.md` 新增第 23 条（文案承诺了功能但无实现）。
- 兼容：协议与 Android 2.4.0 / 2.5.0 互通；Windows 本体更新要求被控端 2.3.9+。
