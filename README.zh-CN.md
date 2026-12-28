[English](README.md) | 简体中文

<div align="center">
  <img src="docs/assets/icon.png" alt="AILancher logo" width="104" />
  <br/>
  <img src="docs/assets/banner.svg" alt="AILancher Banner" width="100%" />
</div>

<p align="center">
  <a href="https://github.com/zkfpk6/AILancher/releases/latest"><img src="https://img.shields.io/github/v/release/zkfpk6/AILancher?style=flat-square&color=7c5cff&label=release" alt="Release"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D6?style=flat-square&logo=windows11&logoColor=white" alt="Platform">
  <img src="https://img.shields.io/badge/Rust-1.101%2B-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/UI-GPUI-7c5cff?style=flat-square" alt="GPUI">
  <a href="https://github.com/zkfpk6/AILancher/stargazers"><img src="https://img.shields.io/github/stars/zkfpk6/AILancher?style=flat-square&color=e3b341" alt="Stars"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="MIT License"></a>
</p>

<p align="center">
  把散落在各处的本地服务，收进一个原生、清爽、好用的 Windows 启动器。<br/>
  单文件绿色运行 · 模板化一键部署 · 实时资源监控 · 服务更新与 AI 辅助配置。
</p>

---

## 界面预览

<p align="center">
  <img src="docs/assets/screenshot-overview.png" alt="AILancher 主界面 — CPU、内存、显卡与进程占用总览" width="860" />
</p>

<p align="center">
  <sub>资源概览：CPU、内存、显卡磁贴与占用分布，左侧为服务列表与实时状态点。</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-memory-release.png" alt="AILancher 释放内存弹窗" width="760" />
</p>

<p align="center">
  <sub>一键释放内存：仅清理工作集或结束后台非关键进程，关键进程白名单可在设置中调整。</sub>
</p>

## 主要特性

### 服务管理

- **模板（Schema）与实例分层**：模板保存可复用的蓝图（字段、参数、默认值、更新源），实例只保存本机路径与用户参数；升级不覆盖个人配置。
- **8 个常用服务模板（首次启动拉取）**：模板与图标不再随压缩包分发，首次启动自动从 GitHub 拉取到 `config/schemas/`（图标位于同目录 `icons/` 子目录），之后可在模板选择器/设置页刷新；支持一键克隆与部署、自动回填路径与参数；也可以从零自定义新增任意 exe、bat、cmd、ps1 或脚本服务。
- **完整的生命周期管理**：启动、停止、重启、端口与进程状态检测、多进程附加启动、Job Object 进程树回收、GBK 中文日志捕获与日志文件轮转。
- **抽屉式参数调校**：JSON 配置结构化表单（中文标签 + 原始键名 + 源码模式切换）、搜索、校验保存、配置文件增删改与二次确认删除。
- **Web 访问置顶**：Basalt、Open WebUI、New API、PanSou、LibreTV、Alma 等 Web 服务的地址与端口置顶展示，并在启动时自动写回引擎配置文件。

### 资源监控

- **实时资源总览**：CPU、内存、显卡（利用率、显存、共享显存、3D 占用）2×2 磁贴与折线图，支持 NVML 直读。
- **进程与流量监控**：按 CPU、内存、显存、3D、上传、下载排序，支持右键定位文件与结束进程；进程级网速与总网速一致。
- **网络与磁盘**：上传、下载速率、磁盘活动时间、容量与温度磁贴。
- **采样历史**：按天保存 JSONL，支持阈值触发记录、按日查询与清理。
- **一键释放内存**：清理工作集或结束非关键进程，白名单可配置。
- **硬件信息页**：CPU、主板、显卡、内存条、显示器与存储设备信息卡片。

### 原生桌面体验

- **Rust + GPUI + Direct3D**：单进程原生渲染，无 WebView、无 .NET 运行时，体积小、常驻内存低。
- **明暗主题与多种配色**：种子色主题联动，圆角、动画、托盘菜单一致。
- **托盘与悬浮窗**：关闭最小化到托盘、单实例；流量悬浮窗（火绒风格白底半透明，全屏应用或游戏时自动隐藏）与鼠标悬停详情窗。
- **开机自启（可选）**：只有你在设置中主动开启时才会写入 Windows 计划任务，程序启动本身不改动任何系统项。
- **绿色便携**：所有路径相对程序所在目录推导，配置、日志、缓存、采样历史都放在 exe 旁边，可整体移动。

### 更新与 AI

- **GitHub 镜像站（默认关闭）**：在「设置 → 网络与启动」开启；镜像列表在 `config/github-mirrors.json` 以 JSON 配置、可直接追加节点并设置前缀/启停，设置页可一键测试连通性。开启后检查更新、下载 Release、读取模板/图标、查询仓库资料与 `git clone` 都会按顺序优先走镜像并自动回退直连；走镜像时不发送 GitHub Token。
- **程序目录下载缓存**：每次下载前先检查程序目录下的 `cache/downloads/`，命中缓存直接复用不重复下载，校验文件大小，安装成功后才删除缓存，失败保留供重试。
- **独立下载窗口**：模板部署、服务更新与应用自更新都会弹出单独的「下载与安装」窗口，展示进度条、百分比、已下载/总大小、实时速度、剩余时间以及命令与控制台输出；原弹窗不再显示进度与日志内容。
- **多源服务更新**：GitHub Release、Tags、Commits、PyPI，支持批量检查（可中止）与逐服务版本列表、更新日志预览。
- **多种安装方式**：`file`、`zip`、`targz`、`command`，支持预发布版本比较与版本固定；未部署的模板服务点击「安装」即自动克隆部署。
- **应用内自身更新**：每次打开主界面自动检查 GitHub 上的最新正式版，有新版本即弹窗提示（可在「设置 → 关于」关闭）；检查到更新后可直接点「立即更新」下载替换程序、同步更新记录与硬件库并自动重启（模板与图标由首次启动/手动刷新从 GitHub 拉取）。
- **GitHub Token 支持**：在「设置 → 网络与启动」填写 Token 后按 5000 次/小时额度访问，Token 测试展示 GitHub 账号、类型、权限摘要以及 Core / Search / GraphQL 剩余额度与重置时间；未配置 Token 导致 GitHub 请求失败时会自动引导前往填写。
- **AI 辅助配置**：接入任意 OpenAI 兼容接口（也支持从 Basalt 一键填入地址、Key 与模型），根据本地探测与 GitHub 联网资料生成或优化服务 JSON，支持模型列表与连接测速。
- **中英双语界面**：在「设置 → 外观 → 界面语言」切换简体中文 / English，点击后界面立即预览切换；保存设置时写入配置，取消则恢复原语言。更新日志、README 与 Release 说明同样提供中英双语，其中仓库 README 与 GitHub Release 默认英文，可切换中文。

## 快速开始

### 下载即用

前往 **[Releases](https://github.com/zkfpk6/AILancher/releases/latest)** 下载最新版本，任选一种方式：

| 资产 | 适合场景 | 内容 |
|---|---|---|
| `AILancher-v1.6.20-win64.zip` | 推荐，离线完整包 | `ailauncher.exe` + `README.md` + `README.zh-CN.md` + `config/release-notes.json` + `config/hardware-db.json`（模板与图标首次启动从 GitHub 拉取） |
| `AILancher-v1.6.20-win64.exe` | 只要主程序 | 单文件 exe，首次运行自动补齐模板与配置目录 |
| `AILancher-v1.6.20-SHA256SUMS.txt` | 校验完整性 | 以上资产的 SHA-256 校验值 |

1. 解压 zip（或直接把 exe 放进一个空目录，例如 `D:\Tools\AILancher\`），双击 `ailauncher.exe` 运行。
2. 首次启动会请求管理员权限（UAC），这是管理本地服务端口与进程所需的正常行为。
3. 程序会在同目录使用或生成 `config/`、`data/`、`logs/`。首次运行会自动从 GitHub 拉取 8 个服务模板与图标到 `config/schemas/`（需联网；失败可在模板选择器或设置页点「刷新模板与图标」重试），但**不会**自动启动任何服务。
4. 点击侧栏「服务」右侧的 **＋**，选择模板或自定义新增，填入程序路径与参数，保存后点击「启动」即可。

> [!TIP]
> 关闭主窗口默认最小化到托盘；需要真正退出请使用托盘右键菜单或设置页底部「退出 AILANCHER」。
> 当前 exe 未做代码签名，Windows SmartScreen 可能会提示未知发布者，选择「更多信息 → 仍要运行」即可。

### 添加一个服务

```text
1. 点击「＋」→ 选择内置模板（如 Basalt、Open WebUI、PanSou）或「自定义新增」
2. 在「编辑参数」抽屉里选择本机可执行文件、工作目录与端口
3. 保存 → 启动 → 在服务详情页查看实时控制台与日志
```

## 内置服务模板

| 模板 | 说明 | 默认地址 | 上游仓库 |
|---|---|---|---|
| **Basalt** | 本地推理 · 多配置切换 | `http://127.0.0.1:5000` | [jesdga95/basalt](https://github.com/jesdga95/basalt) |
| **Alma** | Alma AI Agent 桌面客户端（herdr 图形界面） | `http://localhost:23001` | [yetone/alma](https://github.com/yetone/alma) |
| **Open WebUI** | 对话界面 · 通过 uvx 运行 | `http://127.0.0.1:5001` | — |
| **NewAPI** | API 网关 · 令牌与额度管理 | `http://127.0.0.1:3000` | [QuantumNous/new-api](https://github.com/QuantumNous/new-api) |
| **PanSou** | 网盘搜索 · 后端 + 网关（内置网关，支持一键克隆部署） | `http://127.0.0.1:8080` | [fish2018/pansou](https://github.com/fish2018/pansou) |
| **Cloudflare 隧道** | 内网穿透 · 公网入口 | — | [cloudflare/cloudflared](https://github.com/cloudflare/cloudflared) |
| **LibreTV** | 影视聚合 · Node 服务 | `http://127.0.0.1:8081` | [LibreSpark/LibreTV](https://github.com/LibreSpark/LibreTV) |
| **EasyTier** | 虚拟组网 · 默认免管理员 | — | [EasyTier/EasyTier](https://github.com/EasyTier/EasyTier) |

模板定义统一放在 [`config/schemas/`](config/schemas)，仓库内通过 `config/schemas/index.json` 维护模板清单；Release zip 不再携带模板，首次启动直接去 GitHub 拉取模板与图标，之后可刷新。新增或修改模板无需改动代码（新增模板时同步更新 `index.json`）。

## 工程结构

```text
AILancher/
├─ crates/
│  ├─ core/                    # ail-core：数据模型、配置、模板合并、命令构建、运行器、监控、更新、部署
│  │  ├─ assets/pansou-gateway.exe
│  │  ├─ i18n/                 # 内置翻译表（app.json、core.json）
│  │  └─ tests/                #   集成测试、回归、表驱动矩阵、真实全链路 E2E
│  └─ app/                     # ail-app → ailauncher.exe：GPUI 界面与桌面集成
├─ config/
│  ├─ schemas/*.json           # 8 个服务模板源文件 + index.json（首次启动从 GitHub 拉取，不随 Release zip 分发）
│  ├─ release-notes.json       # 版本更新日志（中英双语，编译期内置兜底）
│  └─ hardware-db.json         # 硬件资料库
├─ docs/                       # 架构设计、机能文档（F-00 ~ F-24）、版本历史与预览图
└─ Cargo.toml                  # Cargo workspace（version = 1.6.20）
```

运行时数据全部位于 exe 同目录：

```text
app/
├─ ailauncher.exe
├─ config/
│  ├─ schemas/*.json           # 服务模板（首次启动从 GitHub 拉取，之后可手动刷新）
│  ├─ schemas/icons/           # 模板与服务图标缓存（与模板同目录树，旧 data/logos 自动迁移）
│  ├─ github-mirrors.json      # GitHub 镜像站列表（JSON 可追加；总开关在设置中，默认关闭）
│  ├─ services/*.json          # 服务实例（本机路径与参数引用）
│  ├─ release-notes.json       # 更新日志（用于更新日志与版本弹窗）
│  └─ hardware-db.json         # 可选硬件资料库
├─ data/
│  ├─ settings.json            # 全局设置（密钥仅存本机，不会上传）
│  ├─ overrides.json           # 用户参数覆盖、主题色、额外配置等
│  └─ sample-history/          # 按天采样历史 YYYY-MM-DD.jsonl
└─ logs/                       # 服务控制台日志与更新日志
```

## 从源码构建

**环境要求**

- Windows 10 / 11 x64
- Rust 工具链 **1.101+**（含 MSVC 链接器与 Windows SDK `rc.exe`）
- Git（用于拉取代码；模板一键部署功能也需要本机 Git）
- 安装 Go 后可使用 PanSou 模板的「本机编译」部署配方

```powershell
git clone https://github.com/zkfpk6/AILancher.git
cd AILancher

# 运行全部测试（核心单元、集成、回归、E2E）
cargo test --workspace

# 构建发布版（产物：target\release\ailauncher.exe）
cargo build --release -p ail-app
```

构建完成后，把 `target\release\ailauncher.exe` 放到任意目录直接运行即可。程序会自动创建 `config/` 与 `data/`；如果希望带上模板与更新记录，可直接使用 Release 中的 zip 包结构。

## 技术架构

| 层 | 选型 | 说明 |
|---|---|---|
| 语言 | Rust 2024 Edition | 无 GC，单二进制发布 |
| 界面 | GPUI（`arc-gpui` 0.4） | 原生 Direct3D 渲染、组件库与动画 |
| 核心 | `ail-core` | 纯逻辑 crate：模板与实例、命令构建、进程运行器、监控、更新与部署 |
| 平台 | Windows API（`windows` 0.62） | Job Object、PDH、NVML、WinHTTP、任务计划、托盘与无边框窗口 |
| 序列化 | `serde` / `serde_json` | 所有配置均为可读可编辑的 JSON |
| 本地化 | 内置 i18n 翻译表 | `ail_core::i18n`，运行时可切换中文 / English |

更多设计细节见 [docs/架构设计-Rust版.md](docs/架构设计-Rust版.md)。

## 文档

- [文档索引](docs/00_索引.md) — 机能 ID 对照与各阶段文档入口
- [Rust 版架构设计](docs/架构设计-Rust版.md) — 工程结构、数据目录、模板分层、Web 门面、一键部署、自身更新
- [更新日志](docs/CHANGELOG.md) · [v1.6.20 版本说明](docs/versions/v1.6.20.md)
- [机能文档](docs/02_要件定义/F-00_非功能与约束.md) — 需求、基本设计与详细设计

## 说明

- **权限与系统改动**：应用以管理员权限运行，用于读取硬件传感器、管理本地服务进程与端口；除你主动开启「开机自启」外，不会写入注册表、计划任务或开机启动项。
- **隐私**：配置、API Key、AI 提示词与服务日志只保存在本机的 `data/` 与 `logs/` 中，不会上传到任何服务器；本仓库不包含任何个人配置或密钥。
- **第三方商标**：文档中出现的 Basalt、Alma、Open WebUI、New API、PanSou、Cloudflare、LibreTV、EasyTier 等名称与图标归各自项目所有。

## License

本项目采用 [MIT License](LICENSE) 开源，可自由使用、修改与分发（请保留版权与许可声明）。欢迎通过 Issue 反馈问题或建议。

