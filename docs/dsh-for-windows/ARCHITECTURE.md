# Architecture

DSH for Windows keeps the official DeepSeek Harness host and replaces only the desktop shell. This repository contains the Rust application under [`apps/desktop-tauri`](../../apps/desktop-tauri) and its documentation. The official DSH source and runtime are external and must be supplied separately; the compatibility target is upstream release tag `dsh-v0.4.0-rc.1`.

## Components

| Component | Path | Responsibility |
| --- | --- | --- |
| Tauri shell | `apps/desktop-tauri/src-tauri/src/lib.rs` | Read configuration, start the carrier, capture the authenticated URL, navigate WebView2, manage the host process, apply WebView2 tuning, and write the host log. |
| Node carrier | `apps/desktop-tauri/src-tauri/desktop-carrier.mjs` | Runs inside the official Node runtime. Resolves the official `@deepseek-ai/dsh-app-boot` and `@deepseek-ai/dsh/profile-boot` modules, loads the reserved `desktop` profile, and calls `runProfile`. |
| WebView2 window | `apps/desktop-tauri/src-tauri/web/index.html` + Tauri window config | Displays the DSH Web UI after the host publishes its tokenized loopback URL. |
| Host process | Official DSH runtime + `DSH_HOME` | The real DSH backend: workspace/session handling, plugins, agent runtime, providers, tools, and the local Web server. |

The carrier is embedded into the Rust binary at compile time. It launches the **official DSH host**; this project does not implement a replacement agent loop, plugin loader, or session store.

## Host HTTP API gateway

The carrier installs a single `HttpGateway` at the composition root before the official DSH modules are imported. Upstream plugins still use the standard `fetch` API, but every Host HTTP API request is routed through the gateway. The gateway exposes a standard request interface and an observer chain:

- `SecurityObserver` rejects embedded URL credentials and credential-bearing requests over non-TLS (unless loopback). It also marks HTTPS-to-HTTP redirects.
- `HttpPerformanceObserver` records request counts, failures, slow requests, and per-origin timing; the carrier logs a redacted summary when it exits.
- `HttpLoggingObserver` writes one structured line per request (`method`, origin/path, status, duration, flags). Query strings, credential headers, and response bodies are never logged.

The gateway returns the native `Response` object unchanged and never consumes response streams. Plugin-level HTTP behavior therefore stays compatible with upstream DSH, including streaming model responses. No feature-specific HTTP patches are used; future platform/session services are expected to be added as gateway routing strategies or observers.

## Startup sequence

1. The Tauri process reads `dsh-tauri.json` next to the executable. Environment variables take precedence over the file.
2. It starts the configured Node binary with `--max-semi-space-size=16`, the embedded carrier (`--input-type=module --eval`), `DSH_HOME`, `DSH_PRIMARY_RUNTIME`, the selected port, and the memory/compile-cache environment settings.
3. The carrier probes the configured port (falls back to an OS-assigned port if busy), then calls the official profile boot APIs. The host creates the authenticated loopback URL and the carrier continues running the host.
4. The Rust reader scans host stdout for the loopback URL containing `token=`. The token value is passed to the WebView and is not written to the log.
5. The window navigates to that URL. WebView2 then loads the official DSH Web client.

Useful log messages are written to `%TEMP%\dsh-tauri-host.log` (or `DSH_TAURI_LOG`):

- `[tauri] host process spawned at <n> ms`, `[tauri] host ready after <n> ms`, and `[tauri] WebView navigation requested at <n> ms` measure the startup stages.
- `[tauri-webview] memory target level -> normal|low`, `suspended`, `resumed` and error lines describe WebView2 tuning.
- The carrier logs a fallback when the preferred port is unavailable.

## Profile and session alignment

The carrier intentionally uses the official `desktop` profile and the real `DSH_HOME`. Workspaces, plugins, settings, and session history therefore remain in the official DSH locations; opening the shell is not a fresh DSH installation.

The WebView2 origin includes the port. The DSH Web client stores UI state in `localStorage`, including the current session/workspace selection (`dsh.sessions.current`, `dsh.workspace.view.v5` in the upstream client). With a port that changes every launch, that state and the WebView2 caches are lost. The shell therefore defaults to a stable port (`59708` in the example configuration) and only falls back when the port is occupied. Changing the port or the Tauri identifier once resets the stored UI state.

## Compatibility guard

- Compatibility target: upstream release tag `dsh-v0.4.0-rc.1` (commit `a27af8b2726eccfcbdbffc1c79b5100248bb81bc`).
- The desktop shell has been end-to-end tested with the official **0.3.0-rc.5** desktop runtime and profile. It does not package or build that runtime.
- Keep the runtime and the existing profile version-compatible. Some DSH versions migrate profile storage in one direction; an older runtime can then refuse to open that profile. When testing another runtime version, use a copy of `DSH_HOME` first.
- Upstream plugins (for example custom bundles) are part of the profile, not this repository. Verify their compatibility with the chosen DSH runtime before upgrading.

## Configuration

Fields of `dsh-tauri.json` (all optional; environment variables override):

| Config field | Environment variable | Meaning |
| --- | --- | --- |
| `runtimeDir` | `DSH_TAURI_RUNTIME_DIR` | Directory containing the official extracted desktop runtime (`node_modules/@deepseek-ai/dsh/package.json`). |
| `node` | `DSH_TAURI_NODE` | Node executable used to run the carrier and host. |
| `home` | `DSH_TAURI_HOME` / `DSH_HOME` | The real DSH home containing `profiles/desktop`. |
| `primaryRuntime` | `DSH_TAURI_PRIMARY_RUNTIME` | DSH primary runtime containing `dependencies/node` and `dependencies/pnpm`. |
| `port` | `DSH_TAURI_PORT` | Preferred loopback port. Omitted or `0` means an OS-assigned port. The example uses `59708`. |

Additional environment variables:

- `DSH_TAURI_LOG` overrides the host log path.
- `NODE_COMPILE_CACHE` overrides the V8 compile-cache directory (the shell otherwise sets `%LOCALAPPDATA%\DSH Tauri\node-compile-cache`).
- `NODE_OPTIONS` is preserved; `--max-semi-space-size=16` is appended only if no semi-space flag is present.

The runtime directory, Node installation, DSH home, and desktop profile must already exist. This shell does not download DSH or create the profile.

## Security properties

- The DSH host is launched with the user's existing privileges and `DSH_HOME`; it can do whatever the official DSH host can do.
- The WebView only loads the local authenticated DSH URL. The tokenized URL is kept in memory and never logged, but the host log still contains ordinary host stderr.
- The stable loopback port is not a security boundary. DSH's own token/cookie authentication and loopback binding remain the access controls. Prefer the default loopback host and do not expose the port on a network interface.
- This repository does not claim sandbox isolation beyond what the official DSH host provides.

## Not ported from the Electron desktop

The current Tauri shell is a working desktop window around the DSH Web UI, not a complete native-shell replacement. It does not implement the official Electron desktop's `window.dshDesktop` preload bridge, desktop-host IPC/auth, shared texture transfer, platform views, tray integration, single-instance guard, deep links, native dialogs, or auto-update. Do not run the Electron desktop app and this shell against the same `DSH_HOME` simultaneously.

## Build

The shell builds independently from the rest of the monorepo:

```powershell
cd apps/desktop-tauri
tauri build --bundles nsis
```

The GitHub release workflow ([`.github/workflows/dsh-for-windows-release.yml`](../../.github/workflows/dsh-for-windows-release.yml)) runs the same build on Windows and publishes the installer and portable executable. Release artifacts contain the shell, not the official DSH runtime.
