# AILancher Rust 版（GPUI）架构设计

> 适用版本：v1.6.15 起。Rust 版以本文档与 `CHANGELOG.md`、`versions/` 为准。

## 1. 工程结构

- `crates/core`（`ail-core`）：数据模型、配置读写、模板/实例合并、命令构建、服务运行器、监控、更新、网络与部署等纯逻辑。
- `crates/app`（`ail-app` → `ailauncher.exe`）：GPUI 界面与桌面集成（主窗、侧边抽屉、弹窗、服务页、设置页、托盘、流量悬浮窗、悬停详情窗）。
- `config/schemas/*.json` + `index.json`：14 个服务模板源文件与清单（Alma、Basalt、Open WebUI、New API、PanSou、Cloudflare Tunnel、LibreTV、EasyTier），保留在仓库供远端拉取；不再内嵌进程序或随 Release zip 分发，首次启动从 GitHub 拉取到 `app/config/schemas/`，图标缓存位于 `app/config/schemas/icons/`，之后可刷新。
- `crates/core/assets/pansou-gateway.exe`：PanSou 网关内置资源，经 `include_bytes!` 随程序发布。

## 2. 数据目录（全部相对程序目录推导）

- `config/services/*.json`：服务实例，仅保存本机路径/可执行文件/配置文件与排序，引用 `"schema": "<模板 id>"`。
- `config/schemas/*.json`：服务模板（通用蓝图：图标、仓库、字段定义、默认值、webAccess、deploy）。
- `data/overrides.json`：用户字段值、附加参数/环境变量、主题色与图标覆盖、额外配置文件、已删除配置文件列表。
- `data/settings.json`：全局设置（主题、缩放、AI、代理、悬浮窗、采样阈值、内存释放白名单等）。
- `data/apps/<dir>/`：模板一键部署克隆/安装目录（如 `data/apps/pansou`）。
- `data/sample-history/YYYY-MM-DD.jsonl`：按天采样历史（仅当 CPU/内存/显存/3D 任一达到阈值时记录）。
- `logs/`：服务控制台日志与更新日志。

## 3. 模板（Schema）与实例分层

- `schemas::merge_schema_instance`：模板提供默认字段/进程参数/状态检测/更新元数据，实例覆盖 exe、cwd、configFiles 等本机属性。
- 编辑服务模板只修改 `config/schemas/<id>.json`，不写本机路径；编辑参数抽屉只修改实例文件与 `data/overrides.json`。
- 模板新增后不会出现在侧栏，需在「新增服务 → 选择模板」创建实例；模板可自带一键部署配方，使「选模板」隐含自动部署能力。

## 4. Web 访问门面（webAccess）

`ServiceDef.webAccess: WebAccessSpec` 统一描述支持 Web 的服务的地址与端口：

- `hostField` / `portField`：对应字段 key（字段允许无 arg/env；UI 在「启动参数」最上方置顶，不属于高级折叠）。
- `configField` / `hostPath` / `portPath`：如 Basalt 的 `config` 字段与 `server.host` / `server.port`；保存抽屉与启动服务前由 `web::apply_config` 写回当前引擎配置文件，配置表单隐藏这两项。
- `portProcess` / `portEnv`：附加进程（PanSou 网关 process[1]）通过环境变量 PORT 接收网页端口。
- `portIsStatus`：默认 true，状态端口跟随端口字段；PanSou 设为 false（状态检测后端端口 backendPort 8888）。
- `web::effective_url`：按 scheme + host + port 计算只读网页地址；`0.0.0.0` / `::` 显示为 `127.0.0.1`。
- 抽屉里「实例配置 → 网页地址」只读展示，不再允许手改。

## 5. 一键部署（deploy）

`ServiceDef.deploy: DeploySpec`：

1. 目标目录固定为程序 `data/apps/<dir>`（防目录穿越）。
2. `git clone --depth 1 [--branch] <repo> <dir>`；目录已有 `.git` 时复用。
3. 按 `bundled` 释放内置资源（如 `pansou-gateway.exe` → `app/gateway.exe`）。
4. 依次执行 `steps`：普通字符串走 `cmd.exe /C`，`ps:` 前缀走 PowerShell（PanSou 用本机 Go 编译 `app/pansou.exe`）。
5. 回填实例：`cwd`、`processes[0].exe`、`secondaryExes`、`update.currentPath`；回填 overrides 字段（`{DIR}` 替换为克隆目录）。
6. 后台线程执行（`jobs::deploy_service_async`），完成后 `BgMsg::DeployDone` 刷新服务并 toast。

## 6. UI 交互要点

- 模板选择弹窗：输入框 `pick:search` 经 `cx.observe` 订阅实时过滤；卡片使用 `block_mouse_except_scroll()`，只拦截点击不拦截滚轮；横幅与文本子项补 `min_w(0)` 防溢出。
- 原生对话框与资源管理器：禁止在 UI 更新闭包中同步调用 `win_dialog::pick` 或 COM；统一经 `jobs::pick_path_async` / `pick_service_path_async` 后台弹窗，结果由 `BgMsg::Picked` 写回；`shell::reveal` 在后台线程 spawn `explorer.exe`。
- 配置文件管理：抽屉始终显示「新增配置」；配置弹窗底部对所有配置提供「删除配置 → 确认删除（再点一次）」；模板预置配置删除记入 `ServiceOverride.deletedConfigFiles`，加载时过滤，磁盘 JSON 与 `.bak.json` 一并删除。
- 版本弹窗：`deploy::needs_deploy` 判断本机尚未部署时，不显示单独的克隆按钮，直接把底部「安装」按钮切换为部署动作（后台执行 `deploy_service_async`，部署期间显示「正在部署…」并禁用）。
- 流量悬浮窗 / 悬停详情窗：全屏媒体时隐藏；1:1 火绒视觉、DPI 缩放与阴影留白见源码注释与 `07_决策记录` 相关条目。
- 更新日志与自身更新：`ConfigStore::load_release_notes` 读取 exe 旁 `config/release-notes.json`，缺失时回退到编译期内置的同一份 JSON；「设置 → 关于 → 检查更新」调用 `updates::check_self_update` 请求 `https://api.github.com/repos/zkfpk6/AILancher/releases/latest`，比较版本后展示更新说明、发布时间与附件，并可打开下载链接或发布页。

## 7. 测试与调试约定

- 单元/回归测试：`cargo test --workspace --offline`；新增逻辑须同步补 `crates/core/tests/full_suite.rs` 或 `crates/app/src/jobs.rs` 等单测。
- Windows 调试遵循 `unobtrusive-debugging` 技能：先探测前台全屏，不弹出可见窗口、不移动鼠标、不做打扰式截图；隐藏态 GPUI 的 PrintWindow 约 20KB 空图不能用于布局判断。
- 全屏媒体时不得显示可见窗口；部署与验证使用隐藏启动（`--tray` / `AIL_START_HIDDEN=1`）。

## 8. 文档与本地目录维护

- 每次发版必须：更新 `Cargo.toml` 版本、`config/release-notes.json`、`docs/CHANGELOG.md`、`docs/versions/v<最新版本>.md`，并生成本地唯一的 Windows 发布件 `build\win\release\AILancher-v<版本>-win64.zip`；Windows Release 只发布该 zip（Android 在独立仓库 `AILancher-Android` 发布 APK）。
- **只保留最新版本（2026-12-30 起）**：本地磁盘仅保留当前最新版本的发布件、证据与版本文档；旧版本发布包、旧备份 exe、旧 `target` / 编译缓存、旧测试结果与旧版本文档一律清理，不保留 archive/old。
- 本地目录：`E:\AILancher\app` 是用户自用目录不得改动；Windows 源码在 `E:\AILancher\win-source`，Android 源码在 `E:\AILancher\android-source`，构建产物/工具链/测试证据/笔记统一放 `E:\AILancher\build`（详见 `build\README.md` 与 ADR-031/032）。
- README 以英文 `README.md` 为默认入口，`README.zh-CN.md` 为简体中文版本，顶部互相链接；GitHub Release 说明默认英文，并在文末附简体中文折叠区。

## 9. 本地化（i18n）

- 运行时模块：`crates/core/src/i18n.rs` 以 `AtomicU8` 保存当前语言（`zh` / `en`），`tr(&'static str)` 精确查表，含 `{...}` 占位符的模板由 `tr_dynamic` / `tf!` 对格式化后的文本进行正则匹配并回填英文；未命中时回退中文。
- 翻译资源：`crates/core/i18n/app.json`（应用层 937 条）与 `core.json`（核心层 336 条）经 `include_str!` 编译期内嵌，不依赖外部文件。
- 设置与启动：`AppSettings.language` 默认 `"zh"`，`ConfigStore::load_settings` 以 `normalize_lang` 兜底；`main.rs` 在启动时应用设置语言，并允许 `AIL_LANG=en` 临时覆盖。设置页外观 Tab 提供切换控件，保存/取消分别持久化或恢复原语言。
- 更新日志：`ReleaseNote.items_en`（JSON `itemsEn`）在英文界面优先展示，缺失时回退中文 `items`。

