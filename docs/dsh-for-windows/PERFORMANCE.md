# Performance notes

This project tunes the Tauri/WebView2 shell and the Node host around real desktop use. The numbers below are real-session observations from the maintainer's machine, not synthetic A/B benchmarks; memory and CPU depend heavily on session length, active agents, plugins, and tool output.

## Tuning implemented

| Area | Implementation |
| --- | --- |
| WebView2 memory while inactive | `SetMemoryUsageTargetLevel` Low when the window loses focus and Normal when it regains focus (`[tauri-webview]` log lines). |
| WebView2 while minimized | `SetIsVisible(false)` + `TrySuspend` on minimize; `SetIsVisible(true)` + `Resume` on restore. |
| WebView2 background work | Chromium flags: disable background networking, component updates, sync, and domain reliability; 64 MiB disk-cache cap; autoplay policy preserved. |
| Node.js new space | Host starts with `--max-semi-space-size=16`; `NODE_OPTIONS=--max-semi-space-size=16` is inherited by Node children. |
| Node.js compilation cache | `NODE_COMPILE_CACHE` points at `%LOCALAPPDATA%\DSH Tauri\node-compile-cache` for the host and its Node children (when not already set). |
| UI state / browser cache reuse | Stable loopback port keeps the WebView2 origin across launches (with an OS-port fallback only when the preferred port is busy). |
| Startup visibility | A small animated startup page is shown while the host boot completes; start stages are timestamped in the host log. |
| Host heap limit | `--max-semi-space-size` caps the V8 young generation only; it is not a full heap cap. The remaining memory is mainly old-space and large-object data. |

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
3. **Startup time**: use the `[tauri] host spawned / host ready / WebView navigation requested` timestamps to separate host boot from WebView load. Options include warming `NODE_COMPILE_CACHE`, trimming startup plugins/watchers, and checking WebView2 cold-start time.
4. **Child Node runtimes**: tool/subagent sessions spawn additional Node processes. The semi-space cap helps, but reducing process count or deferring runtime creation would have a larger effect.
5. **Smaller items**: remove the hidden conhost window, add a single-instance guard, and re-check WebView2 process flags after upstream runtime upgrades.
6. **Runtime upgrade**: the compatibility target is upstream `dsh-v0.4.0-rc.1`, but the tested desktop runtime is `0.3.0-rc.5`. Moving to a later runtime may include upstream memory fixes; it needs plugin compatibility and profile-migration testing first.

## Verification notes

- `[tauri-webview]` lines in `%TEMP%\dsh-tauri-host.log` show focus/minimize transitions and suspension errors.
- The host's V8 spaces can be inspected through its Node inspector; the tuning targets are `new_space` capacity and the per-child `NODE_OPTIONS`.
- Memory measurements are process-tree working set/private bytes snapshots. Compare figures only for similar workloads and uptime.
