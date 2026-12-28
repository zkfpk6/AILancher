# F-24 GitHub 镜像站与远端模板/图标同步 — 要件定义

| 项目 | 内容 |
|---|---|
| 文档ID | F24-REQ |
| 版本 | 1.0（2026-12-28） |
| 适用发行版 | v1.6.19 |
| 状态 | 已实现 |
| 定位 | GitHub 镜像站默认关闭、可配置可测试；模板不再随包分发，首次启动从 GitHub 拉取模板与图标 |

## 1. 目的

让 GitHub 访问在需要时可经可配置镜像站加速并自动回退，同时把服务模板（Schema）与图标缓存统一到同一目录树、改为首次启动远端拉取与后续刷新。

## 2. 要求

| ID | 要求 | 验收条件 | 状态 |
|---|---|---|---|
| REQ-F24-01 | GitHub 镜像站总开关默认关闭，保存在设置 JSON（`githubMirrorEnabled`）。 | AC-01 | 已实现 |
| REQ-F24-02 | 镜像站列表由 `config/github-mirrors.json` 配置，使用 JSON 数组/对象，可追加节点、设置前缀与启停；首次缺失时自动生成默认列表。 | AC-02 | 已实现 |
| REQ-F24-03 | 设置页可开启/关闭镜像站、打开配置文件、重新加载配置，并逐个测试镜像站返回状态与耗时。 | AC-03 | 已实现 |
| REQ-F24-04 | 开启后，所有 GitHub URL（api / raw / github.com / avatars / objects 等）的 GET、HEAD、下载与 git clone 均按顺序优先尝试镜像，失败回退下一个镜像与直连；走镜像时不发送 GitHub Token。 | AC-04 | 已实现 |
| REQ-F24-05 | 图标缓存与模板位于同一文件夹树：`config/schemas/*.json` 与 `config/schemas/icons/*.png|json`；旧 `data/logos/` 首次启动自动迁移。 | AC-05 | 已实现 |
| REQ-F24-06 | 模板不再内嵌/不随 Release zip 分发；首次启动（本地无模板）自动从 GitHub 拉取模板清单、模板与图标，设置页与模板选择器提供「刷新模板与图标」。 | AC-06 | 已实现 |
| REQ-F24-07 | 刷新模板只更新远端清单中的模板，不删除、不覆盖用户自建模板；应用自更新不再从 zip 同步 `config/schemas`。 | AC-07 | 已实现 |

## 3. 受入条件与验证

| ID | 验证方式 | 对应要求 |
|---|---|---|
| AC-01 | 配置/模型单测 + 设置页隐藏截图/代码走查 | REQ-F24-01 |
| AC-02 | `mirror::tests::config_default_is_written_and_then_reloaded` | REQ-F24-02 |
| AC-03 | `mirror::tests::http_mirror_fallback_and_strips_token` + 实网镜像测试 | REQ-F24-03 |
| AC-04 | `mirror::tests::rewrites_only_github_urls_and_keeps_direct_fallback`、`http_mirror_fallback_and_strips_token` | REQ-F24-04 |
| AC-05 | `paths` 单测 + `legacy_logos_migrate_into_schemas_icons_folder` | REQ-F24-05 |
| AC-06 | `templates::tests::repo_manifest_lists_existing_templates` + 首次启动实网拉取 8 模板/8 图标验证 | REQ-F24-06 |
| AC-07 | 自更新代码走查 + 刷新保留自建模板逻辑 | REQ-F24-07 |

## 4. 边界与约束

| 项 | 说明 |
|---|---|
| 平台 | Windows 10/11 x64 |
| 默认状态 | 镜像站默认关闭，不主动改变任何系统级网络配置或系统代理 |
| 安全 | Token 仅随直连 `api.github.com` 发送，不发送给第三方镜像站 |
| 失败处理 | 无网络或模板拉取失败保留本地已有模板并在界面提示，可从模板选择器/设置页重试 |

## v1.6.22 补充

- 内置模板清单由 8 个扩充到 14 个；远端刷新仍以 GitHub `main` 的 `config/schemas/index.json` 为准，新增模板同样随清单同步。
- `full_suite::schemas_builtins_are_valid_and_have_web_and_deploy_invariants` 已按 14 个模板校验结构、Web 访问与部署不变量。

## v1.6.23 补充

- 每次打开程序都自动在后台从 GitHub 拉取最新模板与缺失图标，并实时显示阶段、完成数与进度条。
- 运行日志写入 `logs/app.log`（4MB 轮转），用于定位启动、同步、部署与更新问题。
