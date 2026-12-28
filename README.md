English | [简体中文](README.zh-CN.md)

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
  Bring scattered local services into one native, clean Windows launcher.<br/>
  Single portable executable · template-based one-click deployment · real-time resource monitoring · service updates and AI-assisted configuration.
</p>

---

## Preview

<p align="center">
  <img src="docs/assets/screenshot-overview.png" alt="AILancher main window — CPU, memory, GPU and process usage overview" width="860" />
</p>

<p align="center">
  <sub>Resource overview: CPU, memory and GPU tiles plus usage distribution; the left rail lists services and live status.</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-memory-release.png" alt="AILancher memory release dialog" width="760" />
</p>

<p align="center">
  <sub>One-click memory release: trim working sets or end non-critical background processes, with an editable whitelist in Settings.</sub>
</p>

## Highlights

### Service management

- **Schema and instance separation**: schemas store reusable blueprints (fields, arguments, defaults, update sources); instances store only local paths and user parameters. Upgrades never overwrite personal configuration.
- **8 built-in service templates (fetched on first run)**: one-click clone and deployment with automatic path and argument fill-in; custom services can be added from scratch as any exe, bat, cmd, ps1 or script service.
- **Complete lifecycle management**: start, stop, restart, port and process detection, multi-process attachment, Job Object process-tree cleanup, GBK Chinese log capture and log rotation.
- **Drawer-based configuration**: structured forms for JSON configuration (labels plus raw keys and a source mode), search, validation, and add/edit/delete with confirmation.
- **Pinned web access**: Basalt, Open WebUI, New API, PanSou, LibreTV and Alma show their address and port at the top of the service page, and write them back to engine configuration files on start.

### Resource monitoring

- **Real-time overview**: CPU, memory and GPU (utilization, dedicated memory, shared memory, 3D usage) in a 2×2 tile layout with line charts and direct NVML reads.
- **Process and traffic monitoring**: sort by CPU, memory, GPU memory, 3D, upload or download; locate files or end processes from the context menu; per-process network speed matches total network speed.
- **Network and disk**: upload/download speed, disk active time, capacity and temperature tiles.
- **Sampling history**: daily JSONL files with threshold-triggered recording, per-day browsing and cleanup.
- **One-click memory release**: trim working sets or end non-critical processes with a configurable whitelist.
- **Hardware information page**: cards for CPU, motherboard, graphics card, memory modules, monitors and storage devices.

### Native desktop experience

- **Rust + GPUI + Direct3D**: single-process native rendering with no WebView and no .NET runtime; small footprint and low idle memory usage.
- **Light, dark and color schemes**: seed-color themes keep corners, animations and tray menus consistent.
- **Tray and floating windows**: close to tray, single instance; a Huorong-style translucent traffic monitor (auto-hides in fullscreen apps and games) and a hover detail window.
- **Optional launch at startup**: Windows Task Scheduler entries are written only when you enable the option in Settings; starting the app never changes system settings on its own.
- **Portable by design**: all paths are derived from the executable directory; configuration, logs, caches and sample history live next to the exe and can be moved together.

### Updates and AI

- **GitHub mirrors (off by default)**: enable under Settings → Network & Startup. Mirror entries live in `config/github-mirrors.json` as JSON and can be appended with prefix/enabled flags; the settings page tests each mirror. When enabled, update checks, Release downloads, template/icon fetches, repository lookups and `git clone` try mirrors in order and fall back to direct connection; GitHub Tokens are never sent to mirrors.
- **Download cache under the program directory**: every download checks `cache/downloads/` before fetching, reuses matching cached files instead of downloading again, verifies size, and removes the cache only after installation succeeds.
- **Dedicated download window**: template deployment, service updates and app self-updates each open a standalone Download & Installation window with a progress bar, percentage, downloaded/total size, live speed, ETA and streaming command/console output; previous dialogs stay clean.
- **Multi-source service updates**: GitHub Releases, Tags, Commits and PyPI, with cancellable batch checks, per-service version lists and release-note previews.
- **Multiple install methods**: `file`, `zip`, `targz` and `command`, with pre-release comparison and version pinning. Clicking Install on an undeployed template service clones and deploys it automatically.
- **In-app self-update**: checks the latest stable GitHub release whenever the main window opens and shows a pop-up when an update is available (can be disabled in Settings → About). Clicking Update Now downloads the release zip, replaces the executable, syncs release notes, hardware database and README, and restarts automatically (templates and icons are fetched from GitHub on first run or refreshed manually).
- **GitHub Token support**: add a token in Settings → Network & Startup for a 5,000 requests/hour quota. Token tests show the GitHub account, token type, permission summary, and Core / Search / GraphQL remaining quotas with reset times; when a GitHub request fails without a token, the app guides you to the token setting.
- **AI-assisted configuration**: connect any OpenAI-compatible endpoint (or fill address, key and model from Basalt), and generate or tune service JSON from local probing and GitHub documentation, with model listing and connection tests.
- **Bilingual interface**: switch between Simplified Chinese and English under Settings → Appearance. The language applies immediately, is saved with other settings, and can be canceled to restore the previous language.

## Quick start

### Download and run

Download the latest release from **[Releases](https://github.com/zkfpk6/AILancher/releases/latest)**:

| Asset | Best for | Contents |
|---|---|---|
| `AILancher-v1.6.20-win64.zip` | Recommended, complete offline package | `ailauncher.exe` + `README.md` + `README.zh-CN.md` + `config/release-notes.json` + `config/hardware-db.json` (templates and icons are fetched from GitHub on first run) |
| `AILancher-v1.6.20-win64.exe` | Executable only | Single exe; templates and configuration files are created on first run |
| `AILancher-v1.6.20-SHA256SUMS.txt` | Integrity verification | SHA-256 checksums for the assets above |

1. Extract the zip (or place the exe in an empty directory such as `D:\Tools\AILancher\`) and run `ailauncher.exe`.
2. The app requests administrator privileges (UAC) on first launch, which is required to manage local service ports and processes.
3. It creates and uses `config/`, `data/` and `logs/` next to the executable. The 8 service templates and their icons are fetched from GitHub into `config/schemas/` on first run (network required; retry with “Refresh templates & icons” in the template picker or Settings if it fails), but **no service is started automatically**.
4. Click **+** next to Services in the left rail, choose a template or add a custom service, fill in the executable path and arguments, save, then click Start.

> [!TIP]
> Closing the main window minimizes it to the tray by default. To exit completely, use the tray context menu or **Exit AILancher** at the bottom of Settings.
> The executable is not code-signed yet, so Windows SmartScreen may warn about an unknown publisher. Choose **More info → Run anyway**.

### Add a service

```text
1. Click + and choose a built-in template (Basalt, Open WebUI, PanSou, ...) or Custom service
2. In the Edit parameters drawer, select the local executable, working directory and port
3. Save → Start → view the live console and logs on the service detail page
```

## Built-in service templates

| Template | Description | Default address | Upstream |
|---|---|---|---|
| **Basalt** | Local inference with multiple configuration profiles | `http://127.0.0.1:5000` | [jesdga95/basalt](https://github.com/jesdga95/basalt) |
| **Alma** | Alma AI Agent desktop client (herdr GUI) | `http://localhost:23001` | [yetone/alma](https://github.com/yetone/alma) |
| **Open WebUI** | Chat interface running through uvx | `http://127.0.0.1:5001` | — |
| **NewAPI** | API gateway with tokens and quotas | `http://127.0.0.1:3000` | [QuantumNous/new-api](https://github.com/QuantumNous/new-api) |
| **PanSou** | Cloud-drive search with built-in gateway and one-click deployment | `http://127.0.0.1:8080` | [fish2018/pansou](https://github.com/fish2018/pansou) |
| **Cloudflare Tunnel** | Public tunnel to local services | — | [cloudflare/cloudflared](https://github.com/cloudflare/cloudflared) |
| **LibreTV** | Video aggregation service (Node) | `http://127.0.0.1:8081` | [LibreSpark/LibreTV](https://github.com/LibreSpark/LibreTV) |
| **EasyTier** | Virtual networking, no admin required by default | — | [EasyTier/EasyTier](https://github.com/EasyTier/EasyTier) |

Template definitions live in [`config/schemas/`](config/schemas) with the repository manifest `config/schemas/index.json`. The release zip no longer bundles templates; first launch fetches templates and icons from GitHub, and they can be refreshed later. New or modified templates do not require code changes (update `index.json` when adding a template).

## Project structure

```text
AILancher/
├─ crates/
│  ├─ core/                    # ail-core: models, configuration, schema merging, command building, runner, monitoring, updates, deployment
│  │  ├─ assets/pansou-gateway.exe
│  │  ├─ i18n/                 # built-in translation tables (app.json, core.json)
│  │  └─ tests/                # integration, regression, matrix and real end-to-end tests
│  └─ app/                     # ail-app → ailauncher.exe: GPUI interface and desktop integration
├─ config/
│  ├─ schemas/*.json           # 8 service template sources + index.json (fetched from GitHub on first run, not shipped in the release zip)
│  ├─ release-notes.json       # bilingual release notes (embedded fallback and shipped in releases)
│  └─ hardware-db.json         # hardware reference database
├─ docs/                       # architecture, functional docs (F-00 ~ F-24), version history and preview images
└─ Cargo.toml                  # Cargo workspace (version = 1.6.20)
```

Runtime data lives next to the executable:

```text
app/
├─ ailauncher.exe
├─ config/
│  ├─ schemas/*.json           # service templates (fetched from GitHub on first run, refreshable)
│  ├─ schemas/icons/           # template/service icon cache (same folder tree as templates; legacy data/logos migrates automatically)
│  ├─ github-mirrors.json      # GitHub mirror list (JSON, appendable; master switch in Settings, off by default)
│  ├─ services/*.json          # service instances (local paths and parameter references)
│  ├─ release-notes.json       # release notes used by the notes dialog and version popup
│  └─ hardware-db.json         # optional hardware reference database
├─ data/
│  ├─ settings.json            # global settings (secrets stay local and are never uploaded)
│  ├─ overrides.json           # parameter overrides, accent color, extra configuration
│  └─ sample-history/          # daily sampling history YYYY-MM-DD.jsonl
└─ logs/                       # service console logs and update logs
```

## Build from source

**Requirements**

- Windows 10 / 11 x64
- Rust toolchain **1.101+** (with the MSVC linker and Windows SDK `rc.exe`)
- Git (for cloning the repository and for template deployment)
- Go for the PanSou template's local build recipe

```powershell
git clone https://github.com/zkfpk6/AILancher.git
cd AILancher

# Run all tests (core unit, integration, regression, E2E)
cargo test --workspace

# Build a release binary (target\release\ailauncher.exe)
cargo build --release -p ail-app
```

After building, place `target\release\ailauncher.exe` in any directory and run it. The app creates `config/` and `data/` automatically; use the release zip layout if you want templates and release notes included out of the box.

## Architecture

| Layer | Choice | Notes |
|---|---|---|
| Language | Rust 2024 Edition | No GC, single binary distribution |
| UI | GPUI (`arc-gpui` 0.4) | Native Direct3D rendering, component library and animations |
| Core | `ail-core` | Pure logic crate: templates and instances, command building, process runner, monitoring, updates and deployment |
| Platform | Windows API (`windows` 0.62) | Job Objects, PDH, NVML, WinHTTP, Task Scheduler, tray and borderless windows |
| Serialization | `serde` / `serde_json` | All configuration files are human-readable JSON |
| Localization | Built-in i18n tables | `ail_core::i18n` with runtime switching between Chinese and English |

See [docs/架构设计-Rust版.md](docs/架构设计-Rust版.md) for design details.

## Documentation

- [Documentation index](docs/00_索引.md) — functional ID map and stage documents
- [Rust architecture](docs/架构设计-Rust版.md) — project structure, data directories, schema layers, web facade, deployment and self-update
- [Changelog](docs/CHANGELOG.md) · [v1.6.20 release notes](docs/versions/v1.6.20.md)
- [Functional documentation](docs/02_要件定义/F-00_非功能与约束.md) — requirements, basic design and detailed design

## Notes

- **Permissions and system changes**: the app runs as administrator to read hardware sensors and manage local service processes and ports. It does not write registry entries, scheduled tasks or startup items unless you explicitly enable Launch at startup.
- **Privacy**: configuration, API keys, AI prompts and service logs stay in the local `data/` and `logs/` directories and are never uploaded. This repository contains no personal configuration or secrets.
- **Third-party trademarks**: Basalt, Alma, Open WebUI, New API, PanSou, Cloudflare, LibreTV, EasyTier and their icons belong to their respective projects.

## License

This project is licensed under the [MIT License](LICENSE). You are free to use, modify and distribute it with attribution. Issues and suggestions are welcome.
