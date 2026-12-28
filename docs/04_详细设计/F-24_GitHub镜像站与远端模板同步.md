# F-24 GitHub 镜像站与远端模板/图标同步 — 详细设计

| 项目 | 内容 |
|---|---|
| 文档ID | F24-DD |
| 版本 | 1.0（2026-12-28） |
| 适用发行版 | v1.6.19 |

## 1. 模块与关键函数

| 模块 | 关键项 | 说明 |
|---|---|---|
| `mirror.rs` | `load_config(paths)`、`default_mirrors()`、`candidates(enabled,cfg,url)`、`rewrite_url(prefix,url)`、`is_github_url(url)`、`test_mirrors(settings)` | 配置加载失败返回空列表不覆盖用户文件；默认配置仅在文件缺失时生成 |
| `http.rs` | `request` / `request_raw`、`download` / `download_raw`、`get_raw` | 仅 `request` 与 `download` 改写；`request_raw`/`get_raw` 不应用镜像 |
| `templates.rs` | `sync_from_github(paths,settings,force_icons)`、`TemplateSyncSummary::describe()`、`list_remote_schema_names` | 优先 `config/schemas/index.json`；API 回退；模板 JSON 用 `parse_schema_text` 校验 |
| `schemas.rs` | `parse_schema_text`、`load_schemas` | 移除 `BUILTIN_SCHEMAS` 与 `include_str!`，只读本地目录 |
| `paths.rs` | `logos_dir()`、`legacy_logos_dir()`、`migrate_legacy_logos()`、`github_mirrors_file()` | 迁移仅移动应用缓存；目标已有文件保留目标、删除旧副本 |
| `updates.rs` | `install_self_update` | 删除 zip 内 `config/schemas` 同步逻辑 |
| `deploy.rs` | `deploy_service_with_events` 的 clone 段 | 使用 `mirror::candidates` 顺序尝试；每次失败 `remove_dir_all` 目标目录 |
| `app/shell.rs` | `mirror_test`、`syncing_templates`、`template_sync_msg` | 新 UI 状态字段 |
| `app/jobs.rs` | `start_template_sync_if_needed`、`start_template_sync`、`test_github_mirrors`、`reload_mirror_config`、`BgMsg::MirrorTestDone/TemplatesSynced` | 后台执行同步/测试并写 `logs/templates-sync.log` |
| `app/settings_page.rs` | `toggle_draft("githubMirrorEnabled")`、网络页镜像卡片、文件页图标/镜像卡片与刷新按钮 | 保存设置时重新加载镜像配置 |
| `app/svc_modal.rs` | 模板选择器「刷新模板与图标」按钮与同步状态文案 | 空模板时提示拉取/新建 |

## 2. 错误与回退

- 镜像候选全失败：返回最后一个错误；直连响应非 2xx 时按原逻辑由调用方处理（如 Token 引导）。
- 镜像返回非 2xx：`request` 仅在非最后一个候选继续尝试；最后一个（直连）非 2xx 直接返回给调用方。
- 下载失败：每次候选覆盖临时目标；取消信号为真立即终止，不继续其他候选。
- 模板清单：`index.json` 非 2xx/无效时回退 `https://api.github.com/repos/zkfpk6/AILancher/contents/config/schemas?ref=main`。
- 模板下载部分失败：保留成功项并返回汇总错误明细；全部失败返回 `Err`。
- 旧图标目录迁移：只移动/复制不删除用户模板；旧目录空时移除，非空保留。

## 3. 目录与打包

- 仓库 `config/schemas/*.json` + `index.json` 仍保留，供远端拉取。
- Release zip 只包含 `ailauncher.exe`、`LICENSE`、双语 README、`config/release-notes.json`、`config/hardware-db.json`，不再包含 `config/schemas`。
- 运行期 `config/schemas/icons/` 与模板同目录树；`config/github-mirrors.json` 与模板同级。

## 4. 测试

- `mirror::tests`：默认配置落盘与追加、GitHub 域名、URL 改写/顺序/去重、HTTP 502→200 回退与无 Authorization、Token 不泄露。
- `templates::tests`：清单解析拒绝路径穿越；仓库清单文件全部存在。
- `schemas::tests::repo_schemas_are_sanitized_templates`：仓库 8 模板可解析且字段合法。
- `full_suite::legacy_logos_migrate_into_schemas_icons_folder`：迁移与同名保留。
- 实网验证：空沙盒启动后自动落盘 8 个模板与 16 个图标文件；镜像测试 4 项均通过。

## 5. v1.6.20 补充：Open WebUI 模板与检查更新性能

- Open WebUI 的 GitHub Release 只有源码、没有 Windows 安装包，因此 `config/schemas/webui.json` 的 `update.kind` 改为 `github-release`、`repo=open-webui/open-webui`：版本检查走 GitHub（可被镜像站加速，实测约 1.2s，不再请求会超时的 PyPI JSON）；运行与更新仍由 `installType=command` 的 `uvx --refresh-package open-webui --python 3.12 open-webui=={version} --help` 安装官方 PyPI 包，更新时按所选版本精确安装。`update.repo` 仅用于版本检查：`deploy::repo_of` 对「没有 deploy 配方且 installType=command」的模板返回 None，避免被误判成需要 git clone 部署。
- `updates.rs::detect_uv_cache` 只扫描 `uv/cache/archive-v0/<hash>/` 的直接子项寻找 `<pkg>-*.dist-info`，不再递归包内目录；本机 573 个归档目录实测从 29.6s 降到 143ms。
- 实网验证（沙盒）：新建 webui 实例无需部署克隆（`needs_deploy=false`，运行 exe=uvx.exe）；检查更新 1.22s 返回 current=latest=0.14.3；更新命令 2.72s 退出码 0；直接用离线 uvx 启动 serve 到 127.0.0.1:18080，16.5s 后 `/health` 返回 `{"status":true}`，测试后已结束该沙盒进程并清理。
