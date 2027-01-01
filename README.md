English | [简体中文](README.zh-CN.md)

<div align="center">
  <img src="docs/assets/banner-en.svg" alt="AILancher Banner" width="100%" />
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
  Bring scattered local services into one native, clean Windows console.<br/>
  Service control and configuration · CPU / memory / GPU monitoring · Android remote control
</p>

<p align="center">
  📱 Android: <a href="https://github.com/zkfpk6/AILancher-Android">AILancher-Android</a> — download the APK there, or scan the QR code on this app's Remote Control page.
</p>

---

## What problem does it solve?

Running local AI and developer tools on Windows usually ends up like this: Basalt, Open WebUI, New API, PanSou, LibreTV, Cloudflare Tunnel and EasyTier live in different folders; every boot means finding each exe, opening console windows and remembering ports. Checking which process is eating GPU memory or RAM means switching to Task Manager. And when you step away from the PC, you still want to know whether services are running — or operate the desktop directly.

**AILancher brings all of that into one portable Windows executable:**

- Start, stop, inspect logs, edit configuration and open web pages for every local service from one list.
- See CPU, memory, GPU, network, disk and per-process usage on one live page.
- Flip on **Remote Control**, scan a QR code from your Android device, and check services, release memory or open a remote desktop.

## Example scenarios

- **First thing after boot**: open AILancher, start Basalt + Open WebUI + New API with one click, open a service's Web entry, and glance at GPU memory usage.
- **Before a model run, benchmark or game**: see which process is using CPU, RAM or VRAM; click **Release memory** to trim working sets when needed.
- **Away from the PC**: from the living room, check service status, start/stop services, inspect top resource consumers, or open the remote desktop.
- **Across networks**: start EasyTier or Tailscale first, then connect with AILancher's short link; virtual adapter addresses appear in the remote address list automatically.

## Screenshots

<p align="center">
  <img src="docs/assets/screenshot-control-center.png" alt="AILancher main window: local service list on the left, CPU, memory, GPU and process usage on the right" width="860" />
</p>

<p align="center">
  <sub>Main window: manage all local services on the left; watch CPU / memory / GPU / process usage and distribution on the right.</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-remote-pairing.png" alt="AILancher Remote Control page: toggle, short pairing link, QR code and Android download" width="700" />
</p>

<p align="center">
  <sub>Remote Control: off by default; enabling it creates the pairing link, QR code and Android download block in one card, and manually added addresses are included in both the link and the QR code.</sub>
</p>

<p align="center">
  <img src="docs/assets/screenshot-android-console.png" alt="AILancher Android client overview page" width="210" />
</p>

<p align="center">
  <sub>AILancher for Android (separate repository <a href="https://github.com/zkfpk6/AILancher-Android">AILancher-Android</a>): host status, services, resources and the remote desktop entry.</sub>
</p>

## Core features

### 1. Unified local service management

- **Templates and instances are separate**: templates hold fields, arguments, defaults and update sources; instances only keep local paths and parameters, so upgrades never overwrite personal configuration.
- **14 ready-made templates**: Basalt, Open WebUI, New API, PanSou, LibreTV, Cloudflare Tunnel, EasyTier, Alma, Ollama, ComfyUI and more. Templates and icons are fetched from GitHub on first run; any exe / bat / cmd / ps1 service can also be added from scratch.
- **Full lifecycle**: start, stop, restart, port and process detection, multi-process attachment, Job Object process-tree cleanup, GBK Chinese log capture and log rotation.
- **Configuration and logs**: structured JSON forms (labels + raw keys + source mode), search and validation, add/edit/delete; the service page shows live logs and opens its web entry.
- **One-click deployment and updates**: template services fill in paths and deploy automatically; updates support GitHub Release / Tags / Commits / PyPI with multiple install methods, and progress is shown in a dedicated download window.

### 2. Android remote control

- **Built-in remote host, off on first install and remembered afterwards**: only turning on **Remote Control** starts the listener, screen capture, QR generation and address sync. The switch is persisted, so restarts and upgrades keep your last choice (a failed start stays on and shows the error). Turning it off releases the port and all threads and hides every pairing, download, address and stream detail below the switch.
- **One pairing card**: a single 188×188 pairing QR on the left, with the "scan with your phone" hint, the link box and one Copy button on the right; the Android download is reduced to a single secondary row ("Android download" plus a GitHub Release note). No second QR code, no separate download link box.
- **Own short-link protocol**: `ailauncher://p/<base64url>`, about 49–54 characters, not displayed in plain text; up to 16 IPv4 endpoints fit in one link. The QR code is generated locally and refreshes whenever the aggregated address list changes, including manually added addresses. Manual entries accept IPv4 only and must use the same port; duplicates are reported instead of silently accepted.
- **Multi-endpoint selection**: the PC enumerates every enabled IPv4 adapter (including EasyTier / Tailscale virtual adapters), merges manually added IPv4 entries and refreshes the QR code live when addresses change. The Android stores all endpoints; on every connect or retry it prefers the same subnet, probes endpoints in parallel for 700 ms and picks the lowest latency.
- **Five-page Android console**: Overview (host, CPU/memory/GPU/network/disk/service counts, release memory), Services (search, start/stop/restart, logs, config, Web page), Resources (live summary, top processes, guarded process kill), Remote (low-resolution read-only preview with one-tap full screen) and Settings (all `IP:port` endpoints with latency; manual switch applies to the current session only).
- **Stream quality is chosen on the Android**: Adaptive, or presets Auto / HD 8 Mbps (720p) / FHD 14 Mbps (1080p) / Ultra 30 Mbps (1080p), or a custom target bitrate from 500 kbps to 30 Mbps in 500 kbps steps, at 15 / 30 / 45 / 60 / 90 / 120 / 144 fps over 360p / 540p / 720p / 1080p (16:9). The PC closes the loop on JPEG quality (16–88) and effective frame rate (8 fps floor) to approach the requested bitrate and echoes the target bitrate on its Remote Control page.
- **End-to-end encryption, direct only**: P-256 ECDH + HKDF-SHA256 + AES-256-GCM; no built-in relay. For cross-network access, use EasyTier or Tailscale first.

### 3. Resource and hardware monitoring

- **Live overview**: CPU, memory and GPU tiles (utilization, dedicated memory, shared memory, 3D usage) with line charts and direct NVML reads.
- **Processes and network**: sort by CPU, memory, GPU memory, 3D, upload or download; locate files or end processes from the context menu; per-process network speed matches total network speed.
- **Network, disk and hardware**: upload/download speed, disk active time, capacity and temperature; cards for CPU, motherboard, GPU, memory modules, monitors and storage.
- **One-click memory release**: trim working sets only, or end non-critical processes and trim working sets, with a configurable whitelist.

## Secondary features

- Daily JSONL sampling history with threshold-triggered recording, per-day browsing and cleanup.
- Traffic floating window (auto-hides in fullscreen apps and games), tray minimize, single instance, light/dark themes and seed-color schemes.
- GitHub mirrors, GitHub Token, download cache and in-app self-update.
- AI-assisted service configuration through any OpenAI-compatible endpoint.
- Chinese / English UI, optional launch at startup and portable layout (config, logs and cache stay next to the exe).

## Quick start

Download the latest Windows release zip from **[Releases](https://github.com/zkfpk6/AILancher/releases/latest)**:

| Asset | Contents |
|---|---|
| `AILancher-v2.5.2-win64.zip` | The only Windows release asset: `ailauncher.exe`, bilingual README, `LICENSE`, `config/release-notes.json`, `config/hardware-db.json`; templates and icons are fetched from GitHub on first run |

1. Extract and run `ailauncher.exe` (or place the exe in any folder; config, logs and cache stay in the same directory).
2. First launch requests administrator privileges (for hardware sensors and local service ports/processes) and fetches templates and icons from GitHub; it never starts any service automatically.
3. Click **+** next to Services in the left rail, pick a template or add a custom service, fill in the executable path and arguments, save and click Start.
4. For Android control, turn on Remote Control in the left rail. Use the **Android download** row in the pairing card to get the Android app, then scan the pairing QR code with it.

> Closing the main window minimizes it to the tray by default. To exit completely, use the tray menu or the exit button at the bottom of Settings. The executable is not code-signed yet, so Windows SmartScreen may warn about an unknown publisher — choose **More info → Run anyway**.

## Android client

The Android app lives in the separate repository **[AILancher-Android](https://github.com/zkfpk6/AILancher-Android)** and is distributed as an APK there ([latest release](https://github.com/zkfpk6/AILancher-Android/releases/latest)), not inside Windows releases. The same pairing card on the Remote Control page contains an Android download block with a QR code and copy/open actions, so the Android device can install the app without typing a URL. First launch is a pairing gate (scan QR / paste short link / decode from an image), followed by the devices list and the five-page console. See the Android README for gestures, the low-resolution preview and remote-screen controls.

## Build from source

Requirements: Windows 10/11 x64, Rust 1.101+ (MSVC linker + Windows SDK `rc.exe`), Git; Go is optional for PanSou's local-build recipe.

```powershell
git clone https://github.com/zkfpk6/AILancher.git
cd AILancher

cargo test --workspace --offline
cargo build --release -p ail-app
# output: target/release/ailauncher.exe
```

For local development, Cargo's target directory can point outside the repository to `build/win/target`; build artifacts do not belong in the repository. Runtime data stays next to the executable:

```text
AILancher/
├─ ailauncher.exe
├─ config/        # schemas (fetched on first run), services/*.json, release-notes.json, hardware-db.json
├─ data/          # settings.json, overrides.json, remote.json, sample-history/*.jsonl
└─ logs/          # service console logs and update logs
```

## Architecture

| Layer | Choice | Notes |
|---|---|---|
| Language | Rust 2024 Edition | No GC, single binary distribution |
| UI | GPUI (`arc-gpui` 0.4) | Native Direct3D rendering, components and animations |
| Core | `ail-core` | Templates/instances, command building, process runner, monitoring, updates, deployment, remote protocol |
| Platform | Windows API (`windows` 0.62) | Job Objects, PDH, NVML, WinHTTP, Task Scheduler, tray and borderless windows |
| Serialization | `serde` / `serde_json` | Human-readable JSON configuration |
| Localization | Built-in i18n tables | Runtime switch between Chinese / English |

## Documentation

- [Documentation index](docs/00_索引.md) — functional IDs and stage documents
- [Rust architecture](docs/架构设计-Rust版.md)
- [Changelog](docs/CHANGELOG.md) · [v2.5.2 release notes](docs/versions/v2.5.2.md)
- [Requirements and design](docs/02_要件定义/F-00_非功能与约束.md)

## Notes

- **Permissions and system changes**: the app runs as administrator to read hardware sensors and manage local service processes and ports. It does not write registry entries, scheduled tasks or startup items unless Launch at startup is explicitly enabled.
- **Privacy**: configuration, API keys, AI prompts, remote access keys and service logs stay in the local `data/` and `logs/` directories and are never uploaded. This repository contains no personal configuration or secrets.
- **Third-party trademarks**: Basalt, Alma, Open WebUI, New API, PanSou, Cloudflare, LibreTV, EasyTier, Ollama, ComfyUI and their icons belong to their respective projects.

## License

Licensed under the [MIT License](LICENSE). Free to use, modify and distribute with attribution.


