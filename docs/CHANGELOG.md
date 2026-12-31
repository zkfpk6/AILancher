# AILancher Rust 版更新日志（仅保留最新版本）

> 规则：本地只保留最新版本的更新日志与发布说明（当前 v2.5.0）；新版本发布时同步更新本文件、`docs/versions/v<版本>.md`、`config/release-notes.json` 与 Cargo 版本，并清理旧版本文档与旧构建产物。

## v2.5.0（2026-12-31）

- 远程画质生效值：`set_stream` 三个 `swap` 改为先全部执行再比较，修掉 `||` 短路导致预览请求 360p 仍按 720p 抓屏；`preview_only_mode()` 兜底强制 360/30，`status_json` 与 `capture_loop` 使用同一份生效参数。
- 低清预览：实测 `640x360@30fps q=14 frame=10KB`，满帧约 300 KB/s；静态画面由 JPEG 指纹去重，不重复推。
- Windows 本体更新：新增 `SelfUpdateController` 与 `MobileHost` 的 `app_update_check/install/status`；Android 可检查、下载、安装 Windows 更新，安装后停服、重启、自动重连。
- 更新下载：`core/http.rs` 临时文件改为唯一名 `{原文件名}.http-{pid}-{nanos}`，修掉 `.part` 自指 rename 导致的「替换目标文件失败」。
- 快照裁剪：`snapshot_limited` 按页取进程条数（首页 5、资源 80、服务/远程 0），降低空闲流量。
- 文档：`docs/08_根因与防复发.md` 新增第 20/21/22 条与检查清单 18–20；版本说明、CHANGELOG、release-notes 同步到 2.5.0。
- 兼容：协议与 Android 2.4.0 / 2.5.0 互通；Windows 本体更新要求被控端 2.3.9+。
