# Architecture

DSH for Windows keeps the official DeepSeek Harness host and replaces only the desktop shell. This repository contains the Rust application under [`apps/desktop-tauri`](../../apps/desktop-tauri) and its documentation. The official DSH source and runtime are external and must be supplied separately; the compatibility target is upstream release tag `dsh-v0.4.0-rc.2`.

## Components

| Component | Path | Responsibility |
| --- | --- | --- |
| Tauri shell | `apps/desktop-tauri/src-tauri/src/lib.rs` | Read configuration, apply the single-instance guard, prepare the carrier before window creation, capture the authenticated URL asynchronously, navigate WebView2, manage the host process, apply WebView2 tuning, show startup errors on the splash, and write the host log. |
| Node carrier | `apps/desktop-tauri/src-tauri/desktop-carrier.mjs` | Runs inside the official Node runtime. Resolves the official `@deepseek-ai/dsh-app-boot` and `@deepseek-ai/dsh/profile-boot` modules, installs the HTTP gateway and platform routes, loads the reserved `desktop` profile, and calls `runProfile`. |
| Platform session/API bridge | `apps/desktop-tauri/src-tauri/src/platform.rs` + carrier platform routes | Owns one hidden authenticated WebView2 `PlatformSession`, serves allowlisted platform API requests in that browser context, and reuses the window as the in-app `PlatformView`. |
| Startup diagnostics | `apps/desktop-tauri/src-tauri/src/main-window-init.js`, `src/webview_diagnostics.rs`, `src/single_instance.rs` | Emits `[startup-ui]` milestones to the host log, coalesces duplicate safe loopback RPCs, and enforces a single shell instance. |
| WebView2 window | `apps/desktop-tauri/src-tauri/web/index.html` + Tauri window config | Shows the startup page immediately, then the DSH Web UI after the host publishes its tokenized loopback URL. |
| Host process | Official DSH runtime + `DSH_HOME` | The real DSH backend: workspace/session handling, plugins, agent runtime, providers, tools, and the local Web server. |

The carrier is embedded into the Rust binary at compile time. It launches the **official DSH host**; this project does not implement a replacement agent loop, plugin loader, or session store.

## Host HTTP API gateway

The carrier installs a single `HttpGateway` at the composition root before the official DSH modules are imported. Upstream plugins still use the standard `fetch` API, but every Host HTTP API request is routed through the gateway. The gateway exposes a standard request interface and an observer chain:

- `SecurityObserver` rejects embedded URL credentials and credential-bearing requests over non-TLS (unless loopback). It also marks HTTPS-to-HTTP redirects.
- `HttpPerformanceObserver` records request counts, failures, slow requests, and per-origin timing; the carrier logs a redacted summary when it exits.
- `HttpLoggingObserver` writes one structured line per request (`method`, origin/path, status, duration, flags). Query strings, credential headers, and response bodies are never logged.

The gateway returns the native `Response` object unchanged and never consumes response streams. Plugin-level HTTP behavior therefore stays compatible with upstream DSH, including streaming model responses. Platform API requests use a gateway route strategy backed by the authenticated `PlatformSession`, rather than separate ad-hoc `fetch` wrappers.

## Startup sequence

1. At the start of `run()`, the Tauri process applies the single-instance guard, then reads `dsh-tauri.json` next to the executable. Environment variables take precedence over the file.
2. Before the Tauri builder creates a window, it starts the configured Node binary with `--max-semi-space-size=16`, the embedded carrier (`--input-type=module --eval`), `DSH_HOME`, `DSH_PRIMARY_RUNTIME`, the selected port, and the memory/compile-cache environment settings. The spawned child is held as a `PendingHost` (`[tauri] host process spawned at <n> ms`).
3. The carrier probes the configured port (falls back to an OS-assigned port if busy), then calls the official profile boot APIs. The host creates the authenticated loopback URL and the carrier continues running the host.
4. The Tauri setup hook creates the main window, attaches the pending host to `HostState`, and starts a background reader. A startup failure is painted into the existing splash page instead of blocking window creation.
5. The reader scans host stdout for the loopback URL containing `token=`. When it appears, navigation is scheduled on the Tauri main thread (`[tauri] WebView navigation requested at <n> ms`); the token value is passed to the WebView and is not written to the log.
6. WebView2 loads the official DSH Web client. The injected startup initializer emits `[startup-ui]` milestones and coalesces safe duplicate loopback RPCs.

Useful log messages are written to `%TEMP%\dsh-tauri-host.log` (or `DSH_TAURI_LOG`):

- `[tauri] host process spawned at <n> ms`, `[tauri] host ready after <n> ms`, and `[tauri] WebView navigation requested at <n> ms` measure the startup stages.
- `[startup-ui] +<elapsed>ms event=...` lines record WebView boot, interaction readiness, connection wait, and read-only RPC completion.
- `[tauri-webview] memory target level -> normal|low`, `suspended`, `resumed` and error lines describe WebView2 tuning.
- The carrier logs a fallback when the preferred port is unavailable.

## Platform session services

The carrier obtains the account-scoped platform session from the official `deepseekAccount` service and publishes it to the Rust shell over the private child-process stdout pipe. Credentials are never written to logs and are not sent to the main DSH document. The shell starts a `PlatformSession` worker that owns one hidden WebView2 window on the platform origin:

- The account grant token is copied only into the platform window's initialization script, which exposes the same `window.dsh` embedded contract used by the official platform pages. The platform window may navigate only within the platform origin.
- The carrier's `HttpGateway` has a route strategy for the account profile endpoint. Allowlisted platform requests are forwarded to the shell, executed with `fetch` inside the authenticated platform browser context, and returned as a normal `Response` to the DSH account plugin. This serves the profile endpoint from the browser session instead of the Node HTTP stack that the platform edge rejects. The route allowlist and origin are validated independently in the carrier and in Rust.
- The same PlatformSession window is reused as the `PlatformView`: usage, top-up, and account links from the main DSH window are opened in that single in-app window. Closing the PlatformView hides it and lowers the WebView memory target; closing the main window destroys it. Other external links still open in the system browser.
- Every request is timed and logged with a sanitized URL and no token, headers, query string, or response body. The profile response body is passed back to the account plugin but is never logged.

Release 0.3.0 validates the platform session and profile route against the official 0.4.0-rc.2 desktop runtime using its official desktop bundles. The previous 0.3.0-rc.5 runtime remains supported. The compatibility target is now 0.4.0-rc.2. The account card's profile endpoint previously returned HTTP 403 from the Node stack (including the official Electron Node runtime); the browser-session route returns HTTP 200 and the account UI renders the profile.

## Profile and session alignment

The carrier intentionally uses the official `desktop` profile and the real `DSH_HOME`. Workspaces, plugins, settings, and session history therefore remain in the official DSH locations; opening the shell is not a fresh DSH installation.

The WebView2 origin includes the port. The DSH Web client stores UI state in `localStorage`, including the current session/workspace selection (`dsh.sessions.current`, `dsh.workspace.view.v5` in the upstream client). With a port that changes every launch, that state and the WebView2 caches are lost. The shell therefore defaults to a stable port (`59708` in the example configuration) and only falls back when the port is occupied. Changing the port or the Tauri identifier once resets the stored UI state.

## Startup observability, RPC coalescing, and single-instance guard

The main Tauri WebView receives an initialization script (`src-tauri/src/main-window-init.js`) on every top-level document. It is inert on non-loopback origins and becomes active on the DSH Host origin. A companion Rust observer in `webview_diagnostics.rs` writes sanitized events to the host log:

- `[startup-ui] +<elapsed>ms event=document-start|dom-content-loaded|load|ui-input` mark page boot and interaction-ready milestones.
- `ws-open` and `ws-first-message` record logical WebSocket paths (never frames), and `connection-slow` is emitted when the client reports that its connection generation is still not ready after 3 seconds.
- `api-complete` records duration/status for selected read-only RPCs; `api-coalesced` sums duplicate requests served from an in-flight request or a short-lived completed response.

The same script wraps only same-origin JSON POST calls to an allowlist of read-only `/api/` endpoints. Calls with the same endpoint and payload (excluding the per-call RPC correlation id) share one in-flight HTTP request; the shared JSON envelope's correlation id is rewritten per caller. Metadata endpoints may keep a completed response for 250-1000 ms, and only during the first 30 seconds of a document. Write, streaming, account-mutating, telemetry, and unknown endpoints are never coalesced. The shared network request continues if one caller aborts; each caller's own abort signal is still honored locally.

The single-instance guard uses a named Windows mutex checked before the Host is spawned. A second launch focuses the existing **DeepSeek Harness** window and exits without starting a second Host. `DSH_TAURI_ALLOW_MULTI=1` bypasses the guard and is required by multi-instance test harnesses.

## Runtime startup optimizations and model-call tracing

The carrier applies three additional startup optimizations only when the loaded runtime package version is `0.3.0-rc.5` or `0.4.0-rc.2`. On other runtime versions they are skipped automatically:

- Lazy agent-preset activation: declared presets register without eagerly mounting every preset plugin tree; a preset is activated when `retain` is called. Opt out with `DSH_TAURI_LAZY_PRESETS=0`.
- Lazy boot settings: zero-argument `settings.describe()` returns no forms until the host emits its tokenized URL, then reverts to the upstream behavior. Opt out with `DSH_TAURI_LAZY_SETTINGS=0`.
- Native realpath during boot: `fs.realpathSync.native` is used while the host composes its module graph, then the original implementation is restored. Opt out with `DSH_TAURI_NATIVE_REALPATH=0`.

These optimizations touch upstream internals, so each one is attempted defensively and revalidation is required when the runtime changes. The 0.4.0-rc.2 run applied all three and was smoke-tested with a default-workspace session.

With `DSH_TAURI_TRACE_LLM=1`, the HTTP gateway also records a bounded caller stack for `POST https://api.deepseek.com/anthropic/v1/messages` as `[llm-trace]` lines. It is diagnostic-only and off by default; it logs code locations, not tokens, headers, query strings, request bodies, or response bodies.

## Compatibility guard

- Compatibility target: upstream release tag `dsh-v0.4.0-rc.2` (commit `29eacede0b60be1d4943f53ab40854d55a207ffd`).
- The desktop shell has been end-to-end tested with the official **0.4.0-rc.2** desktop runtime and profile (official desktop bundles; a test session in the default workspace). It does not package or build that runtime.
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
- `DSH_TAURI_ALLOW_MULTI=1` bypasses the single-instance guard for explicit multi-instance testing.
- `DSH_TAURI_LAZY_PRESETS=0`, `DSH_TAURI_LAZY_SETTINGS=0`, and `DSH_TAURI_NATIVE_REALPATH=0` disable the three startup optimizations (supported on 0.3.0-rc.5 and 0.4.0-rc.2) described above.
- `DSH_TAURI_TRACE_LLM=1` enables bounded, sanitized caller stacks for model `/messages` requests (`[llm-trace]`).
- `NODE_COMPILE_CACHE` overrides the V8 compile-cache directory (the shell otherwise sets `%LOCALAPPDATA%\DSH Tauri\node-compile-cache`).
- `NODE_OPTIONS` is preserved; `--max-semi-space-size=16` is appended only if no semi-space flag is present.

The runtime directory, Node installation, DSH home, and desktop profile must already exist. This shell does not download DSH or create the profile.

## Security properties

- The DSH host is launched with the user's existing privileges and `DSH_HOME`; it can do whatever the official DSH host can do.
- The WebView only loads the local authenticated DSH URL. The tokenized URL is kept in memory and never logged, but the host log still contains ordinary host stderr.
- The stable loopback port is not a security boundary. DSH's own token/cookie authentication and loopback binding remain the access controls. Prefer the default loopback host and do not expose the port on a network interface.
- This repository does not claim sandbox isolation beyond what the official DSH host provides.

## Not ported from the Electron desktop

The current Tauri shell is a working desktop window around the DSH Web UI, not a complete native-shell replacement. It does not implement the official Electron desktop's `window.dshDesktop` preload bridge, desktop-host IPC/auth, shared texture transfer, the in-page Electron Platform overlay (`window.dshPlatform`), tray integration, deep links, native dialogs, or auto-update. Platform pages open in a separate in-app PlatformView window. The named-mutex single-instance guard and startup diagnostics are implemented. Do not run the Electron desktop app and this shell against the same `DSH_HOME` simultaneously.

## Build

The shell builds independently from the rest of the monorepo:

```powershell
cd apps/desktop-tauri
tauri build --bundles nsis
```

The GitHub release workflow ([`.github/workflows/dsh-for-windows-release.yml`](../../.github/workflows/dsh-for-windows-release.yml)) runs the same build on Windows and publishes the installer and portable executable. Release artifacts contain the shell, not the official DSH runtime.