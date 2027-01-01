[English](README.md) | 简体中文

<div align="center">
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
  把散落在电脑各处的本地服务，收进一个原生、清爽的 Windows 控制台。<br/>
  服务启停与配置 · CPU / 内存 / 显卡监控 · Android 远程控制
</p>

<p align="center">
  📱 Android：<a href="https://github.com/zkfpk6/AILancher-Android">AILancher-Android</a> —— 到该仓库下载 APK，或扫本应用「远程控制」页的二维码直接装。
</p>

---

## 它解决什么问题

在 Windows 上跑本地 AI 工具和服务，经常是这样一个状态：Basalt、Open WebUI、New API、PanSou、LibreTV、Cloudflare Tunnel、EasyTier 各自放在不同目录，每次开机要逐个找 exe、开黑框、记端口；想知道谁在吃显存、谁占了内存，还得打开任务管理器翻；偶尔离开电脑，又想看一眼服务有没有跑、或者直接操作一下桌面。

**AILancher 把这些事收进一个单文件绿色 exe：**

- 所有本地服务在一个列表里启停、看日志、改配置、打开 Web 页面；
- CPU、内存、显卡、网络、磁盘与进程占用在同一页实时看到；
- 打开「远程控制」后，Android 扫码即可查看服务、释放内存，或进入远程桌面。

## 使用场景举例

- **日常开机的第一件事**：打开 AILancher，一键启动 Basalt + Open WebUI + New API，点服务右侧的 Web 入口直接打开页面；顺便看一眼显存占用。
- **跑模型 / 压测 / 游戏前**：看哪个进程在吃 CPU、内存、显存；需要时点「释放内存」清理工作集。
- **离开电脑后**：在客厅用 Android 连回 Windows，查看服务状态并启停、看资源 Top 进程，或打开远程桌面。
- **跨网络**：先在 Windows 或 Android 上启动 EasyTier / Tailscale 组网，再通过 AILancher 的短链接直连；虚拟网卡地址会自动出现在远程地址列表里。

## 界面一览

<p align="center">
  <img src="docs/assets/screenshot-control-center.png" alt="AILancher 主界面：左侧本地服务列表，右侧 CPU、内存、显卡与进程占用" width="860" />
</p>

<p align="center">
  <sub>主界面：左侧管理全部本地服务，右侧同时看 CPU / 内存 / 显卡 / 进程占用与占用分布。</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-remote-pairing.png" alt="AILancher 远程控制页：开关、配对短链接、二维码与 Android 下载" width="700" />
</p>

<p align="center">
  <sub>远程控制：默认关闭；打开后在同一张卡内生成配对短链接、二维码与 Android 下载入口，手动追加地址也会进入链接与二维码。</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-android-console.png" alt="AILancher Android 客户端总览页" width="210" />
</p>

<p align="center">
  <sub>Android AILancher（独立仓库 <a href="https://github.com/zkfpk6/AILancher-Android">AILancher-Android</a>）：看主机状态、服务、资源，也可以进入远程桌面。</sub>
</p>

## 核心功能

### 1. 本地服务统一管理

- **模板与实例分层**：模板保存字段、参数、默认值与更新源；实例只保存本机路径和参数，升级不覆盖个人配置。
- **14 个常用模板**：Basalt、Open WebUI、New API、PanSou、LibreTV、Cloudflare Tunnel、EasyTier、Alma、Ollama、ComfyUI 等；首次启动自动从 GitHub 拉取模板与图标，也可以从零自定义任意 exe / bat / cmd / ps1 服务。
- **完整生命周期**：启动、停止、重启、端口与进程状态检测、多进程附加、Job Object 进程树回收、GBK 中文日志捕获与日志轮转。
- **配置与日志**：结构化 JSON 表单（标签 + 原始键 + 源码模式）、搜索校验、增删改查；服务详情页直接看日志、打开 Web 入口。
- **一键部署与更新**：模板服务自动回填路径并部署；支持 GitHub Release / Tags / Commits / PyPI 多源检查和多种安装方式，下载过程在独立窗口中显示进度与日志。

### 2. Android 远程控制

- **内置远程宿主，首次安装默认关闭、之后记住选择**：打开「远程控制」开关后才监听端口、抓屏、出码与同步地址；开关状态持久化，重启或升级后保持上次选择（启动失败保持开启并显示错误）；关闭即释放监听和全部线程，并收起下方所有配对、下载、地址与画面参数。
- **一张配对卡**：左边一张 188×188 配对二维码，右边「用手机扫码配对」标题、指引、链接框与「复制链接」按钮；Android 下载收成卡内一行（「Android 下载」按钮 + GitHub Release 说明），不出现第二张二维码。
- **自有协议短链接**：`ailauncher://p/<base64url>`，约 49–54 字符，非明文显示；一条链接最多装 16 个 IPv4 端点。二维码由本机离线生成，地址聚合结果（含手动追加）变化时自动刷新。手动追加只接受 IPv4 且端口必须与远程端口一致，重复地址会直接报错而不是静默成功。
- **多地址自动选路**：Windows 枚举全部已启用 IPv4 网卡（含 EasyTier / Tailscale 虚拟网卡），并合并手动追加的 IPv4 地址；地址变化时实时刷新二维码。Android 保存全部端点，每次连接或断线重试优先同网段、700ms 并行探测，选延迟最低的端点。
- **Android 五页控制台**：概览（主机、CPU/内存/GPU/网络/磁盘/服务数、释放内存）、服务（搜索、启停重启、日志、配置、Web 页面）、资源（实时汇总、进程 Top、结束进程保护）、远程（低清只读预览，轻触进入全屏）、设置（全部端点 IP:port 与延迟、手动切换端点）。
- **远程画质由 Android 决定**：自适应，或预设 自动 / 高清 8M（720p）/ 超清 14M（1080p）/ 原画 30M（1080p），或自定义目标码率 500 kbps–30 Mbps（步进 500）；帧率 15 / 30 / 45 / 60 / 90 / 120 / 144 fps，分辨率支持 360p / 540p / 720p / 1080p（16:9）。Windows 端按目标码率闭环调 JPEG 质量（16–88）与有效帧率（下限 8 fps），并在远程页回显目标码率。
- **端到端加密与直连**：P-256 ECDH + HKDF-SHA256 + AES-256-GCM；仅直连，不内置中继。跨网络请先用 EasyTier 或 Tailscale 组网。

### 3. 资源与硬件监控

- **实时总览**：CPU、内存、显卡（利用率、显存、共享显存、3D 占用）磁贴与折线图，支持 NVML 直读。
- **进程与网络**：按 CPU、内存、显存、3D、上传、下载排序；右键定位文件或结束进程；进程级网速与总网速一致。
- **网络、磁盘与硬件信息**：上下行速率、磁盘活动时间与容量温度；CPU、主板、显卡、内存条、显示器、存储设备卡片。
- **一键释放内存**：仅清理工作集，或结束非关键进程 + 清理工作集（带可配置白名单）。

## 次要功能

- 采样历史按天保存 JSONL，支持阈值触发、按日浏览与清理。
- 流量悬浮窗（全屏应用/游戏时自动隐藏）、托盘最小化、单实例、明暗主题与种子色配色。
- GitHub 镜像站、GitHub Token、下载缓存、应用内自更新。
- AI 辅助生成/优化服务 JSON（OpenAI 兼容接口）。
- 中英双语界面、可选开机自启、绿色便携（配置/日志/缓存都在 exe 同目录）。

## 快速开始

前往 **[Releases](https://github.com/zkfpk6/AILancher/releases/latest)** 下载最新 Windows 发布 zip：

| 资产 | 说明 |
|---|---|
| `AILancher-v2.5.2-win64.zip` | Windows 唯一 Release 资产：`ailauncher.exe`、双语 README、`LICENSE`、`config/release-notes.json`、`config/hardware-db.json`；模板与图标首次启动从 GitHub 拉取 |

1. 解压后双击 `ailauncher.exe`（或把 exe 放进任意目录运行，配置、日志、缓存会保存在同目录）。
2. 首次启动请求管理员权限（用于读取硬件传感器、管理本地服务端口与进程），并自动从 GitHub 拉取模板与图标；不会自动启动任何服务。
3. 点击左侧「服务」旁的 **＋**，选择模板或自定义新增，填入路径与参数，保存后点击「启动」。
4. 需要 Android 控制时，点击左侧「远程控制」打开开关；先用配对卡里的「Android 下载」装上客户端，再扫上方的配对二维码。

> 关闭主窗口默认最小化到托盘；彻底退出请用托盘右键菜单或设置页底部的退出按钮。当前 exe 未做代码签名，Windows SmartScreen 可能提示未知发布者，选择「更多信息 → 仍要运行」即可。

## Android

安卓客户端在独立仓库 **[AILancher-Android](https://github.com/zkfpk6/AILancher-Android)** 发布 APK（[最新 Release](https://github.com/zkfpk6/AILancher-Android/releases/latest)），不在 Windows 仓库的 Release 里。远程控制页的同一张配对卡内含 Android 下载区：小二维码、打开下载页与复制下载链接，不用在 Android 上手动输地址。首次启动是配对门（扫码 / 粘贴短链接 / 从图片识别），配对后进入设备列表与五页控制台；远程 tab 自带低清只读预览，轻触进入全屏，具体手势与远程画面操作见 Android 仓库 README。

## 从源码构建

环境要求：Windows 10/11 x64、Rust 工具链 1.101+（MSVC 链接器 + Windows SDK `rc.exe`）、Git；PanSou 模板的本机编译配方还需要 Go。

```powershell
git clone https://github.com/zkfpk6/AILancher.git
cd AILancher

cargo test --workspace --offline
cargo build --release -p ail-app
# 产物：target/release/ailauncher.exe
```

本地开发时 Cargo target 可指向仓库外的 `build/win/target`，仓库内不保留 `target/` 等构建产物。程序运行时数据全部位于 exe 同目录：

```text
AILancher/
├─ ailauncher.exe
├─ config/        # schemas（首次启动拉取）、services/*.json、release-notes.json、hardware-db.json
├─ data/          # settings.json、overrides.json、remote.json、sample-history/*.jsonl
└─ logs/          # 服务控制台日志与更新日志
```

## 技术架构

| 层 | 选型 | 说明 |
|---|---|---|
| 语言 | Rust 2024 Edition | 无 GC，单二进制发布 |
| 界面 | GPUI（`arc-gpui` 0.4） | 原生 Direct3D 渲染、组件与动画 |
| 核心 | `ail-core` | 模板与实例、命令构建、进程运行器、监控、更新、部署、远程协议 |
| 平台 | Windows API（`windows` 0.62） | Job Object、PDH、NVML、WinHTTP、任务计划、托盘与无边框窗口 |
| 序列化 | `serde` / `serde_json` | 所有配置为可读可编辑 JSON |
| 本地化 | 内置 i18n 表 | 运行时可切换中文 / English |

## 文档

- [文档索引](docs/00_索引.md) — 机能 ID 与各阶段文档入口
- [Rust 版架构设计](docs/架构设计-Rust版.md)
- [更新日志](docs/CHANGELOG.md) · [v2.5.2 版本说明](docs/versions/v2.5.2.md)
- [需求与设计文档](docs/02_要件定义/F-00_非功能与约束.md)

## 说明

- **权限与系统改动**：应用以管理员权限运行，用于读取硬件传感器、管理本地服务进程与端口；除主动开启「开机自启」外，不写入注册表、计划任务或开机启动项。
- **隐私**：配置、API Key、AI 提示词、远程访问密钥与服务日志只保存在本机 `data/` 与 `logs/`，不会上传；本仓库不含个人配置或密钥。
- **第三方商标**：Basalt、Alma、Open WebUI、New API、PanSou、Cloudflare、LibreTV、EasyTier、Ollama、ComfyUI 等名称与图标归各自项目所有。

## License

本项目采用 [MIT License](LICENSE) 开源，可自由使用、修改与分发（请保留版权与许可声明）。


