# DSH for Windows — Tauri shell

This directory contains the added Rust/Tauri desktop shell. It boots the official DSH `desktop` profile and shows the official DSH Web UI in WebView2. It is **not** a DSH host implementation.

See the repository [README](../../README.md) for project overview, and [docs/dsh-for-windows/ARCHITECTURE.md](../../docs/dsh-for-windows/ARCHITECTURE.md) for the startup flow and compatibility rules.

## Layout

```text
src-tauri/
├─ src/lib.rs              Tauri shell, host process management, WebView2 tuning
├─ src/platform.rs         authenticated PlatformSession/PlatformView and platform API bridge
├─ src/single_instance.rs  named-mutex single-instance guard
├─ src/webview_diagnostics.rs
├─ src/main-window-init.js startup telemetry and read-only RPC coalescing
├─ desktop-carrier.mjs     Node carrier embedded into the Rust binary
├─ web/index.html          startup page shown while the host boots
├─ dsh-tauri.example.json  example machine configuration
├─ tauri.conf.json         Tauri window, bundle, and Chromium flags
├─ Cargo.toml              Rust crate metadata
└─ icons/                  application icons
```

## Prerequisites

- Windows 10/11 x64 with Microsoft Edge WebView2 Runtime.
- An extracted official DSH desktop runtime whose directory contains `node_modules/@deepseek-ai/dsh/package.json`.
- Node.js from the official DSH primary runtime.
- An existing official DSH home containing `profiles/desktop`.

The tested combination is the official DSH 0.4.0-rc.2 runtime and profile; the compatibility target is upstream `dsh-v0.4.0-rc.2`. The previous 0.3.0-rc.5 runtime remains supported. Third-party plugins must be compatible with the chosen runtime; do not mix incompatible runtime/profile versions.

## Configure

The shell reads `dsh-tauri.json` from the directory containing `dsh.exe`. A built installer includes `dsh-tauri.example.json`; copy it to `dsh-tauri.json` and edit the paths. Environment variables take precedence over the file.

```json
{
  "runtimeDir": "C:/path/to/official-dsh-runtime/dsh",
  "node": "C:/path/to/official-dsh-node/bin/node.exe",
  "home": "C:/Users/YOUR_NAME/.dsh",
  "primaryRuntime": "C:/Users/YOUR_NAME/.dsh/dsh-runtimes/dsh-primary-runtime",
  "port": 59708
}
```

| Field | Environment override | Notes |
| --- | --- | --- |
| `runtimeDir` | `DSH_TAURI_RUNTIME_DIR` | Extracted official desktop runtime root. |
| `node` | `DSH_TAURI_NODE` | Node executable used for the carrier and host. |
| `home` | `DSH_TAURI_HOME` (also sets `DSH_HOME`) | Real DSH home. |
| `primaryRuntime` | `DSH_TAURI_PRIMARY_RUNTIME` | Official DSH primary runtime (Node + pnpm + runtimes). |
| `port` | `DSH_TAURI_PORT` | Preferred loopback port; `0` or omitted selects an OS-assigned port. |
| — | `DSH_TAURI_LOG` | Overrides the host log path. Default: `%TEMP%\dsh-tauri-host.log`. |
| — | `DSH_TAURI_ALLOW_MULTI` | Set to `1` to bypass the single-instance mutex for explicit multi-instance testing. |
| — | `DSH_TAURI_LAZY_PRESETS` | Set to `0` to disable lazy agent-preset activation (0.3.0-rc.5 and 0.4.0-rc.2 startup optimization). |
| — | `DSH_TAURI_LAZY_SETTINGS` | Set to `0` to disable deferred boot settings validation (0.3.0-rc.5 and 0.4.0-rc.2 startup optimization). |
| — | `DSH_TAURI_NATIVE_REALPATH` | Set to `0` to disable native `realpath` during boot (0.3.0-rc.5 and 0.4.0-rc.2 startup optimization). |
| — | `DSH_TAURI_TRACE_LLM` | Set to `1` to log sanitized caller stacks for Host model `/messages` requests (`[llm-trace]`); off by default. |

The Node carrier resolves the configured runtime, loads its `@deepseek-ai/dsh-app-boot` and `@deepseek-ai/dsh/profile-boot` modules, and runs the `desktop` profile with `--no-open --host 127.0.0.1 --port <port>`.

## Build

Requirements: Rust stable with the MSVC toolchain, Node.js 22, and Tauri CLI 2.13.1.

```powershell
npm install --global @tauri-apps/cli@2.13.1
cd apps/desktop-tauri
tauri build --bundles nsis
```

Outputs:

- Executable: `src-tauri/target/release/dsh.exe`
- Installer: `src-tauri/target/release/bundle/nsis/DSH for Windows_<version>_x64-setup.exe`

The [release workflow](../../.github/workflows/dsh-for-windows-release.yml) performs the same build on a GitHub Windows runner and publishes the installer and a portable zip. The release tag must equal the `version` in `src-tauri/tauri.conf.json`.

## Runtime behavior

- The window loads a small animated startup page immediately. The host is prepared before the main window is built, and a background reader navigates to the tokenized local DSH URL when it becomes available. Startup/navigation failures are shown on that startup page; the tokenized URL is never written to the host log.
- The main WebView runs a startup initializer that writes `[startup-ui]` milestones and coalesces duplicate read-only `/api` calls during the first 30 seconds of a document (safe metadata endpoints may use short TTLs). It is inert on non-loopback origins.
- One hidden WebView2 `PlatformSession` serves allowlisted platform API requests; account, usage, and top-up links open in the in-app `PlatformView`. Closing it hides it and lowers its memory target; closing the main window destroys it.
- A second guarded launch focuses the existing main window and exits without starting another Host (override with `DSH_TAURI_ALLOW_MULTI=1` for tests).
- The host inherits `DSH_HOME`, `DSH_PRIMARY_RUNTIME`, and `NODE_OPTIONS` with `--max-semi-space-size=16` (unless a semi-space flag is already set).
- If `NODE_COMPILE_CACHE` is not set, the shell sets it to `%LOCALAPPDATA%\DSH Tauri\node-compile-cache` for the host and its Node children.
- The host log records the preferred port fallback, startup timing (`[tauri]`, `[startup-ui]`), and WebView2 tuning events. With `DSH_TAURI_TRACE_LLM=1` it also records `[llm-trace]` call stacks for model `/messages` requests.
- WebView2 uses low memory target when unfocused, normal when focused, and suspends/resumes when the window is minimized/restored. These are controlled by `WindowEvent` handlers in `src-tauri/src/lib.rs`.

### WebView2 flags

`tauri.conf.json` supplies additional browser arguments: disabled msWebOOUI/msPdfOOUI/msSmartScreenProtection, autoplay policy `no-user-gesture-required`, disabled background networking/component updates/sync/domain reliability, a 64 MiB disk-cache limit, and `--force-prefers-reduced-motion`. Tauri's default WebView2 arguments are not automatically merged into `additionalBrowserArgs`, so this list keeps the required defaults.

## Known limitations

- Windows only; WebView2 is required.
- The official Electron desktop native bridge (`window.dshDesktop`), desktop-host IPC/auth, preload APIs, shared textures, the in-page Electron Platform overlay (`window.dshPlatform`), tray, deep links, native dialogs, and auto-update are not implemented. Platform pages open in a separate in-app PlatformView window.
- Single-instance protection is implemented with a per-session Windows named mutex. Multi-instance tests must set `DSH_TAURI_ALLOW_MULTI=1`.
- Release artifacts contain this shell only, not the official DSH runtime, Node.js, or a DSH home. The [README](../../README.md) lists the runtime prerequisites.
- No code signing is configured; downloaded installers may trigger a SmartScreen warning.

## Troubleshooting

- Read `%TEMP%\dsh-tauri-host.log` first. It contains host stderr (starts with `[tauri]` for shell messages) but never the tokenized URL.
- Missing runtime/config: the log reports the missing environment variable or config field. Verify `dsh-tauri.json` is next to `dsh.exe`.
- Profile errors: make sure `DSH_HOME/profiles/desktop/package.json` exists. Create the profile with the official DSH app first.
- Version migration errors: use a backup of `DSH_HOME` and a runtime matching the profile. Do not open a migrated profile with an older runtime.
- Port fallback messages: another process is using the preferred port; the shell selects an OS-assigned port. That changes the WebView2 origin for the run, so previously stored UI state is not shown.
