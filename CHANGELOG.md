# Changelog

All notable changes to DSH for Windows. This project is early alpha and may change features and compatibility between minor releases.

## 0.2.0 - 2026-12-27

### Added

- **PlatformSession and Platform API bridge**: the shell owns one hidden, authenticated WebView2 platform session; allowlisted platform API requests run in that browser context. The DSH account profile endpoint is served from the platform session.
- **PlatformView**: usage, top-up, and account links from the DSH UI open in a single in-app platform window instead of the system browser. Other external links still open in the system browser.
- **Startup observability**: the main WebView emits `[startup-ui]` milestones (document start, load, input-ready, WebSocket, connection-slow, API completion) to the host log.
- **Read-only Host RPC coalescing**: identical in-flight read-only loopback calls share one request during the first 30 seconds of a document; safe metadata endpoints may use short completed-response TTLs.
- **Single-instance guard**: a per-session Windows named mutex prevents a second shell launch from spawning another Host and focuses the existing window. `DSH_TAURI_ALLOW_MULTI=1` opts out for tests.
- **Unified Host HTTP gateway**: security, performance, and redacted logging observers around Host `fetch` traffic.
- **Opt-in model-call tracing**: `DSH_TAURI_TRACE_LLM=1` adds bounded, sanitized caller stacks for Host model `/messages` requests (`[llm-trace]`).

### Changed

- The Host process is prepared before the Tauri builder creates the main window; setup attaches it and a background reader schedules navigation. Startup failures are shown on the startup page.
- On the validated 0.3.0-rc.5 runtime, the carrier activates agent presets lazily, defers boot settings validation until the tokenized URL is available, and uses native `realpath` during boot. Each has an environment opt-out.
- WebView2 enables `--force-prefers-reduced-motion`.
- Platform account, usage, and top-up pages now use the in-app PlatformView rather than the system browser.

### Known gaps

- The release was validated against official DSH 0.3.0-rc.5; the compatibility target 0.4.0-rc.1 still needs runtime verification.
- The roughly 6.7 s connection-generation wait observed during startup is still present; startup telemetry now makes it visible.
- Each new session still pays for an extra model call to generate its title; the shell exposes tracing for this call but does not disable title generation.
- The Electron native bridge (`window.dshDesktop`), desktop-host IPC/auth, in-page Platform overlay (`window.dshPlatform`), tray, deep links, native dialogs, and auto-update are not implemented.
- Installers are unsigned.

## 0.1.0 - 2026-12-27

- Initial public release: Tauri 2 shell around the official DSH `desktop` profile with WebView2 tuning, stable loopback origin, and a Windows release workflow.
