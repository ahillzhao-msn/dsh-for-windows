# DSH for Windows

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Release workflow](https://github.com/ahillzhao-msn/dsh-for-windows/actions/workflows/dsh-for-windows-release.yml/badge.svg)](https://github.com/ahillzhao-msn/dsh-for-windows/actions/workflows/dsh-for-windows-release.yml)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg)](#requirements)

> **A Rust/Tauri refactor of the DSH desktop shell for Windows, built on DeepSeek Harness (DSH).**
>
> 本项目是基于 **DeepSeek Harness（DSH）** 重构的 **Rust 版 DSH for Windows**。它保留官方 DSH 的 runtime、`desktop` profile、`DSH_HOME`、插件、配置和会话，只把桌面外壳从 Electron 换成 Rust + Tauri 2 + WebView2。

This is an independent, community-built project. It is **not** an official DeepSeek product and is not affiliated with or endorsed by DeepSeek. The DSH host, agent runtime, Web UI, plugin system, and profile data come from the official upstream DSH project; this repository replaces the **desktop shell** only. This repository contains only the DSH for Windows shell and its documentation; it does not include the DeepSeek Harness source tree, upstream developer tooling, or agent configuration files.

## Status

- Latest release: **0.3.0** (early alpha). The Tauri shell, desktop-profile boot path, installer, and release pipeline are working.
- Compatibility target: upstream release tag [`dsh-v0.4.0-rc.2`](https://github.com/deepseek-ai/deepseek-harness/tree/dsh-v0.4.0-rc.2) (commit `29eacede`).
- The shell has been validated against the official **DSH 0.4.0-rc.2 desktop runtime** and its official desktop bundles; the previous **0.3.0-rc.5** runtime remains supported. The validation used a copy of a real home with third-party plugins removed and a test session in the default workspace only. Third-party plugins (for example LOOM and the Claude Code subagent) must be updated to versions compatible with DSH 0.4.0; upgrading an older home can also migrate profile/session data, so back up `DSH_HOME` first. Building the desktop runtime from upstream source is not automated in this repository; prepare it from the official DeepSeek Harness release.
- The release artifacts currently contain the **Tauri shell only** (installer + portable `dsh.exe`). They do **not** bundle the official DSH runtime, Node.js, or a ready-made `DSH_HOME`. See [Requirements](#requirements) and [docs/dsh-for-windows/ARCHITECTURE.md](docs/dsh-for-windows/ARCHITECTURE.md).

## What this project provides

- **Rust/Tauri desktop shell** in [`apps/desktop-tauri`](apps/desktop-tauri): a small Rust process starts the official `desktop` profile, captures its authenticated loopback URL, and shows it in a WebView2 window.
- **Same DSH identity and data**: uses the official runtime's `runProfile` / `loadProfileDirectory` APIs, the reserved `desktop` profile, and the real `DSH_HOME`, so workspaces, plugins, settings, and session history stay in the official locations.
- **Unified Host HTTP API layer**: all Host `fetch` traffic passes through one gateway with security, performance, and redacted structured-logging observers. The gateway rejects credentials in URLs, requires HTTPS (or loopback HTTP) for credential-bearing requests, records latency/slow-request metrics, and never logs query strings, credential headers, or response bodies.
- **Desktop memory tuning**: WebView2 memory target Low when unfocused / Normal when focused, WebView2 `TrySuspend`/`Resume` on minimize/restore, constrained background Chromium features and disk cache, and Node.js V8 new-space / compile-cache limits.
- **Non-blocking startup**: the Host process is prepared before the Tauri window is built, so WebView2 paints the startup page while the Host boots; startup and navigation failures are shown on the startup page. On the validated 0.3.0-rc.5 and 0.4.0-rc.2 runtimes the carrier also activates only retained agent presets, defers boot settings validation until the Host token exists, and uses native `realpath` during boot. Those three optimizations are runtime-gated; opt out with `DSH_TAURI_LAZY_PRESETS=0`, `DSH_TAURI_LAZY_SETTINGS=0`, and `DSH_TAURI_NATIVE_REALPATH=0`.
- **Session restoration**: a stable loopback port keeps the WebView2 origin (and therefore `localStorage` UI state and browser caches) across launches. If the preferred port is busy, the carrier falls back to an OS-assigned port and logs it.
- **Platform session services**: the carrier publishes the official account platform session to the Rust shell over a private pipe. The shell owns an authenticated hidden WebView2 platform session, serves allowlisted Platform API calls inside that browser context (including the account profile endpoint rejected on the Node HTTP stack), and opens platform account/usage/top-up pages in a single in-app PlatformView. Security, performance, and sanitized logging observers cover the session and API lifecycle.
- **Startup observability and shell request coalescing**: the main WebView runs an initialization script that emits startup milestones to the host log (`[startup-ui] document-start`, `ui-input`, `ws-open`, `ws-first-message`, `connection-slow`, `api-complete`, `api-coalesced`). It also transparently coalesces identical concurrent read-only Host RPCs (for example repeated `models/catalog` and `agentPresets/list` calls) during the first 30 seconds of a document, with short TTLs limited to safe metadata endpoints. No write or streaming endpoint is coalesced.
- **Single-instance guard**: a per-session named mutex prevents a second Tauri launch from spawning another Host or touching the same desktop profile; the existing main window is focused instead. Set `DSH_TAURI_ALLOW_MULTI=1` to opt out for explicit multi-instance testing.
- **Opt-in model-call tracing**: set `DSH_TAURI_TRACE_LLM=1` to write a sanitized caller stack for each Host request to the Anthropic `/messages` endpoint (`[llm-trace]`). It is off by default and never logs tokens, headers, query strings, or request/response bodies.
- **Reproducible Windows release workflow**: see [.github/workflows/dsh-for-windows-release.yml](.github/workflows/dsh-for-windows-release.yml).

## Requirements

- Windows 10/11 x64 and the Microsoft Edge WebView2 Runtime (preinstalled on Windows 11).
- An **official DSH runtime** and Node.js installation. The tested configuration uses the official 0.4.0-rc.2 runtime extracted from the installed DeepSeek Harness desktop app, plus the official Node binary and `dsh-primary-runtime`.
- A `DSH_HOME` with an existing `desktop` profile created by the official DeepSeek Harness app.
- A local `dsh-tauri.json` next to `dsh.exe` (or the matching environment variables). A sample is bundled as `dsh-tauri.example.json`; see [apps/desktop-tauri/README.md](apps/desktop-tauri/README.md).

The release does **not** include the DSH runtime or Node. Prepare those from the official DeepSeek Harness release, point the shell at them, and keep the runtime and profile versions compatible. Do not open one DSH profile with two different incompatible runtime versions; some DSH upgrades migrate profile storage in one direction.

## Quick start

1. Install the official DeepSeek Harness desktop app once and create/use a `desktop` profile.
2. Download the latest release. Run the NSIS installer, or unzip the portable build.
3. Next to `dsh.exe`, copy `dsh-tauri.example.json` to `dsh-tauri.json` and fill in your runtime paths, Node path, `DSH_HOME`, and primary runtime path. Alternatively set the `DSH_TAURI_*` environment variables.
4. Start **DSH for Windows**. The Tauri window loads the authenticated DSH Web UI from the official local host.

Prefer environment variables on a development machine:

```powershell
$env:DSH_TAURI_RUNTIME_DIR = 'C:\path\to\official-dsh-runtime'
$env:DSH_TAURI_NODE = 'C:\path\to\node.exe'
$env:DSH_TAURI_HOME = 'C:\Users\you\.dsh'
$env:DSH_TAURI_PRIMARY_RUNTIME = 'C:\Users\you\.dsh\dsh-runtimes\dsh-primary-runtime'
dsh.exe
```

## Build from source

Prerequisites: Rust stable with the MSVC toolchain, Node.js 22, Tauri CLI 2.13.x, and the Windows SDK used by Tauri.

```powershell
npm install --global @tauri-apps/cli@2.13.1
cd apps/desktop-tauri
tauri build --bundles nsis
```

The executable is `src-tauri/target/release/dsh.exe`; the NSIS installer is under `src-tauri/target/release/bundle/nsis/`.

## Release / CI

Pushing a tag matching `v*` runs the Windows release workflow. The tag must match `version` in `apps/desktop-tauri/src-tauri/tauri.conf.json` (currently `0.3.0`).

```powershell
git tag v0.3.0
git push origin v0.3.0
```

The workflow builds the shell with Tauri, creates an NSIS installer and a portable zip (with the example config, README, and LICENSE), and publishes them to the GitHub Release for that tag. Actions have `contents: write` permission only for this job. See [CHANGELOG.md](CHANGELOG.md) for release history and known gaps.

## Repository layout

| Path | Contents |
| --- | --- |
| `apps/desktop-tauri/` | **Our Rust/Tauri shell** (`src-tauri/`), startup page, icons, example config, and shell documentation. |
| `docs/dsh-for-windows/` | Architecture, compatibility guard, performance notes. |
| `CREDITS.md` | Upstream and third-party citations, license notes, and trademark guidance. |
| `CHANGELOG.md` | Release history, feature notes, and known gaps. |
| `.github/workflows/dsh-for-windows-release.yml` | Windows build + GitHub Release pipeline. |
| `LICENSE` | MIT license for this project's code and documentation. |

## Design notes

- The Tauri shell never substitutes its own agent host. It launches the official runtime and only replaces the Electron shell.
- The stable loopback port (default `59708`) is an origin-stability measure, not a security boundary. The host binds to `127.0.0.1` and still uses DSH's token/cookie auth; the tokenized URL is never written to logs.
- The WebView2 origin holds UI state (for example the current session/workspace keys in `localStorage`). Changing ports or the Tauri identifier resets that state.
- See [docs/dsh-for-windows/PERFORMANCE.md](docs/dsh-for-windows/PERFORMANCE.md) for real-session measurements, tuning details, and remaining optimization targets.
- See [docs/dsh-for-windows/ARCHITECTURE.md](docs/dsh-for-windows/ARCHITECTURE.md) for startup flow, process model, version compatibility, and known gaps.

## Not yet ported / limitations

The Tauri shell currently does not implement the official Electron desktop's native bridge (`window.dshDesktop`), desktop-host IPC/auth, preload APIs, shared textures, the in-page Electron Platform overlay (`window.dshPlatform`), tray integration, or auto-update. Platform account, usage, and top-up pages open in a separate in-app PlatformView window rather than the Electron overlay. It is a usable desktop window around the DSH Web UI, but not yet a complete replacement for every native Electron desktop feature. Do not run the official Electron app and this shell against the same `DSH_HOME` at the same time.

## Credits and citations

This project builds directly on the work of others. See [CREDITS.md](CREDITS.md) for full citations and license details. In short:

- **[DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)** (MIT, Copyright © 2026 DeepSeek) — upstream runtime, `desktop` profile, Web UI, plugin framework, docs, and DSH branding. Compatibility target: release tag `dsh-v0.4.0-rc.2`.
- **[Tauri 2](https://github.com/tauri-apps/tauri)** (MIT OR Apache-2.0), [wry](https://github.com/tauri-apps/wry), [webview2-com](https://github.com/wravery/webview2-rs) (MIT), [windows-core](https://github.com/microsoft/windows-rs) — Rust desktop shell and WebView2 integration.
- **Microsoft Edge WebView2 Runtime / WebView2Loader** — WebView2 runtime and loader subject to Microsoft's terms.
- **[hjdhnx/dsh-desktop](https://github.com/hjdhnx/dsh-desktop)** — read-only architecture reference for migrating the DSH Desktop shell from Electron to Tauri + Node sidecar. No code was copied from this repository; it has no license file at the time of writing.
- Rust crates [serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json), and [url](https://github.com/servo/rust-url) (MIT OR Apache-2.0); CI uses GitHub Actions, `dtolnay/rust-toolchain`, and `softprops/action-gh-release`.

## License

MIT. See [LICENSE](LICENSE). The DSH for Windows code and documentation in this repository are Copyright © 2026 ahillzhao-msn and contributors. DeepSeek Harness is a separate MIT-licensed project (Copyright © 2026 DeepSeek); its source is not included in this repository. Names, trademarks, and brand assets such as DSH branding and the app icon follow the upstream [BRAND_GUIDELINES.md](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.4.0-rc.2/BRAND_GUIDELINES.md) and remain the property of their owners; the MIT license does not grant trademark rights.

## Upstream (not included in this repository)

- Upstream repository: <https://github.com/deepseek-ai/deepseek-harness>
- Compatibility target: `dsh-v0.4.0-rc.2` (`29eacede0b60be1d4943f53ab40854d55a207ffd`)
- Upstream documentation: <https://github.com/deepseek-ai/deepseek-harness/tree/dsh-v0.4.0-rc.2>
- This project repository: <https://github.com/ahillzhao-msn/dsh-for-windows>
