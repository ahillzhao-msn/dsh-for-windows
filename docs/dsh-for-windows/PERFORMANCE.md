# Performance notes

This project tunes the Tauri/WebView2 shell and the Node host around real desktop use. The numbers below are real-session observations from the maintainer's machine, not synthetic A/B benchmarks; memory and CPU depend heavily on session length, active agents, plugins, and tool output.

## Tuning implemented

| Area | Implementation |
| --- | --- |
| WebView2 memory while inactive | `SetMemoryUsageTargetLevel` Low when the window loses focus and Normal when it regains focus (`[tauri-webview]` log lines). |
| WebView2 while minimized | `SetIsVisible(false)` + `TrySuspend` on minimize; `SetIsVisible(true)` + `Resume` on restore. |
| WebView2 background work | Chromium flags: disable background networking, component updates, sync, and domain reliability; 64 MiB disk-cache cap; autoplay policy preserved; `--force-prefers-reduced-motion`. |
| Node.js new space | Host starts with `--max-semi-space-size=16`; `NODE_OPTIONS=--max-semi-space-size=16` is inherited by Node children. |
| Node.js compilation cache | `NODE_COMPILE_CACHE` points at `%LOCALAPPDATA%\DSH Tauri\node-compile-cache` for the host and its Node children (when not already set). |
| UI state / browser cache reuse | Stable loopback port keeps the WebView2 origin across launches (with an OS-port fallback only when the preferred port is busy). |
| Non-blocking host startup | The host process is prepared before the Tauri builder creates a window; the setup hook attaches it and a background reader schedules navigation. Startup failures are painted onto the splash instead of blocking window creation. |
| Startup visibility | The splash page appears immediately; host readiness/navigation stages and renderer startup milestones are timestamped in the host log (`[tauri]` and `[startup-ui]`). |
| Startup RPC coalescing | An injected renderer initializer shares in-flight duplicate read-only loopback RPCs for the first 30 seconds of a document; safe metadata endpoints may use short completed-response TTLs (250-1000 ms). Writes, streams, telemetry, and unknown endpoints are excluded. |
| 0.3.0-rc.5 / 0.4.0-rc.2 startup path | For the validated runtimes, the carrier activates agent presets lazily, defers boot settings validation until the host token exists, and uses native `realpath` during boot. Each is attempted defensively and has an environment opt-out. |
| Model-call diagnostics | `DSH_TAURI_TRACE_LLM=1` logs a bounded, sanitized caller stack for Host `/anthropic/v1/messages` requests; off by default. |
| Host heap limit | `--max-semi-space-size` caps the V8 young generation only; it is not a full heap cap. The remaining memory is mainly old-space and large-object data. |

## Startup observations (clean test home, 0.4.0-rc.2)

Measured with the official DSH 0.4.0-rc.2 runtime and a cleaned copy of a real home (official desktop bundles, no sessions or third-party plugins), with startup telemetry enabled:

- Baseline shell 0.2.0 (startup optimizations not applied on 0.4.0): host ready **11.96 s**, `ui-input` **16.51 s**, `/api/session/list` complete **24.01 s**, account profile **24.39 s**.
- Shell 0.3.0 (the lazy-preset, lazy-settings, and native-realpath startup optimizations applied to 0.4.0-rc.2): host ready **9.99 s**, `ui-input` **14.88 s**, `/api/session/list` complete **22.87 s**, account profile **23.18 s**.
- A first launch against a large copied legacy home took **28.4 s** to host-ready; the next launch took **13.4 s**. Upgrading a legacy home can add one-time migration/workload cost as well as cold module caches.
- The remaining gap between `ui-input` and session data is still about **7.5-8 s** after the shell's startup changes. The host's remote-event stream is gated by DSH's `appReady` service, so this is host/plugin readiness rather than Tauri window startup. It is now the largest single startup cost.
- Duplicate startup requests coalesced in a run included `models/catalog` (up to 5 calls), `credentials/describe` (3), `llm/listConfigurableProviders` (2), `llm/listProviders` (2), and `web/listProviders` (2); counts vary between runs.

## Session-level observations

- Clicking a different session updated the selected-row state and window title in about **95 ms** in one test. That measurement did not isolate message-content rendering, which is still the more likely rendering cost for long transcripts.
- A new session adds one extra model call for **session-title generation** (stack trace: `dsh-session-title-first-prompt-llm`). Continuing an existing session invokes only the agent loop call. Disabling the title provider reduced new-session calls from two to one but falls back to a truncated first-prompt title, so title generation remains enabled. The wall-clock benefit is not yet proven.
- These are candidate areas for session-level work; the long-session rendering and connection-generation investigations continue upstream in the DSH host/client.

## Real-load sample

One sample from a real `DSH_HOME`, with a long-running session and active tool calls:

- Process tree: 15 processes, working set about **1433 MB**, private memory about **1057 MB**.
- WebView2: 6 processes, working set about **562 MB** (private about **350 MB**).
- Node family: 6 processes, working set about **730 MB**. The main host had an RSS of about **435 MB** after ~226 s; its V8 `new_space` was **8 MB used / 32 MB capacity**.
- The Tauri process itself was about **25 MB** working set; a hidden `conhost.exe` accounted for about **7 MB**.
- An active CPU sample from the same work session: about **9.3 CPU-seconds over a 6-second window**, with WebView2 responsible for about **7.6 CPU-seconds** and the Node family for about **1.2**.

These figures vary with workload. The main observed costs remaining are the Node host's retained old-space objects and WebView2 rendering during streaming/long sessions.

## Current bottlenecks and next steps

1. **Host retained heap**: old-space objects (roughly 180 MB in the sample) and large-object space (roughly 37 MB) need heap-snapshot analysis. Candidate consumers are session/projection caches, tool output retained for replay, and plugin state. Any fix here belongs in DSH host/session code, not in the Rust shell.
2. **WebView2 rendering CPU**: long transcripts, tool cards, and streaming markdown account for most active CPU. Possible work: virtualize long session lists, coalesce streamed updates, avoid full re-renders, and defer off-screen work. This requires changes in the DSH Web client.
3. **Connection-generation wait**: the startup telemetry isolates roughly 8 s between renderer input-ready and session data on 0.4.0-rc.2. The host's remote-event mux is withheld until DSH `appReady` commits. Further progress requires reporting/tracing the remaining loader settlement work; shell-side startup patches and duplicate-RPC removal are already in place.
4. **Child Node runtimes**: tool/subagent sessions spawn additional Node processes. The semi-space cap helps, but reducing process count or deferring runtime creation would have a larger effect.
5. **User-visible progress**: connection, plugin, render, and model waits are largely opaque in the DSH UI; startup telemetry is currently written only to logs. Exposing a lightweight phase/progress indicator would address perceived slowness without changing the host.
6. **Session title generation**: each new session currently pays for an extra title LLM call. Options include the deterministic first-prompt fallback or an explicit opt-in/deferred title strategy; title quality must be weighed against the saved call.
7. **Third-party plugins and home migration**: 0.3.0 was validated with official DSH 0.4.0-rc.2 desktop bundles. Third-party plugins such as LOOM and the Claude Code subagent must be updated to versions compatible with 0.4.0; older homes may also migrate storage on first open. Back up `DSH_HOME` before upgrading.

## Verification notes

- `[tauri-webview]` lines in `%TEMP%\dsh-tauri-host.log` show focus/minimize transitions and suspension errors.
- `[tauri]` lines record host spawn, readiness, and navigation timing; `[startup-ui]` lines record the WebView boot/connection/API milestones and coalesced request counts.
- `DSH_TAURI_TRACE_LLM=1` emits `[llm-trace]` caller stacks for model calls; request/response bodies, tokens, headers, and query strings are not logged.
- The three startup optimizations (supported on 0.3.0-rc.5 and 0.4.0-rc.2) can be disabled independently with `DSH_TAURI_LAZY_PRESETS=0`, `DSH_TAURI_LAZY_SETTINGS=0`, and `DSH_TAURI_NATIVE_REALPATH=0`.
- The host's V8 spaces can be inspected through its Node inspector; the tuning targets are `new_space` capacity and the per-child `NODE_OPTIONS`.
- Memory measurements are process-tree working set/private bytes snapshots. Compare figures only for similar workloads and uptime.
