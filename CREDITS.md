# Credits and third-party notices

DSH for Windows is an independent project built for [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) and targeting release tag `dsh-v0.4.0-rc.1` (commit `a27af8b2726eccfcbdbffc1c79b5100248bb81bc`). The official upstream project supplies the DSH runtime, `desktop` profile, Web UI, plugin framework, documentation, and branding. This repository contains only the DSH for Windows shell and its documentation; the upstream source tree is not included.

## Upstream project

- **DeepSeek Harness (DSH)** — <https://github.com/deepseek-ai/deepseek-harness>
  - License: MIT, Copyright © 2026 DeepSeek (see the [upstream LICENSE](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.4.0-rc.1/LICENSE)).
  - Used as the external host/runtime executed by the Tauri shell; its source is not included in this repository.

## Rust and Tauri stack

- **Tauri 2** (`tauri` 2.13.1) — <https://github.com/tauri-apps/tauri> — MIT OR Apache-2.0.
- **wry** (0.58.2) — <https://github.com/tauri-apps/wry> — Apache-2.0 OR MIT.
- **webview2-com** (0.39.1) — <https://github.com/wravery/webview2-rs> — MIT.
- **windows-core** (0.62.2) — <https://github.com/microsoft/windows-rs> — MIT OR Apache-2.0.
- **serde** / **serde_json** — <https://github.com/serde-rs/serde>, <https://github.com/serde-rs/json> — MIT OR Apache-2.0.
- **url** — <https://github.com/servo/rust-url> — MIT OR Apache-2.0.

Exact resolved versions are recorded in [`apps/desktop-tauri/src-tauri/Cargo.lock`](apps/desktop-tauri/src-tauri/Cargo.lock). The upstream repository's [THIRD_PARTY_NOTICES.md](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.4.0-rc.1/THIRD_PARTY_NOTICES.md) covers the dependencies of the DSH codebase.

## Microsoft WebView2

- The shell hosts the DSH Web UI in the **Microsoft Edge WebView2 Runtime**. WebView2 and the WebView2 loader are Microsoft components and are subject to Microsoft's license terms. They are not redistributed in this repository; CI release artifacts include the Tauri-built WebView2 loader if the build produces one.

## Reference-only project

- **[hjdhnx/dsh-desktop](https://github.com/hjdhnx/dsh-desktop)** — a public reference for migrating the DSH Desktop shell from Electron to a Tauri (Rust shell + Node sidecar) architecture. It was consulted read-only for architecture ideas. No source code was copied from it, and it had no license file at the time this project was assembled.

## Project code and documentation

The following files in this repository are licensed under the MIT license:

- [`apps/desktop-tauri/`](apps/desktop-tauri/) — the Rust/Tauri desktop shell, embedded Node carrier, startup page, icons, and example configuration.
- [`docs/dsh-for-windows/`](docs/dsh-for-windows/) — architecture and performance documentation for the project.
- [`.github/workflows/dsh-for-windows-release.yml`](.github/workflows/dsh-for-windows-release.yml) — Windows build and GitHub Release workflow.
- The rewritten root [README.md](README.md) and this file.

Copyright © 2026 ahillzhao-msn and contributors, MIT.

## CI actions

The release workflow uses GitHub-hosted actions and tools: `actions/checkout`, `actions/setup-node`, `dtolnay/rust-toolchain`, and `softprops/action-gh-release`. Each is governed by its own repository license and the GitHub Actions terms of service.

## Names, trademarks, and brand assets

DSH and DeepSeek Harness names, marks, the application icon, and other brand materials remain the property of DeepSeek. This project is independent and is not endorsed by or affiliated with DeepSeek. The use of "DSH" in the project name and descriptions follows the upstream [BRAND_GUIDELINES.md](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.4.0-rc.1/BRAND_GUIDELINES.md). If you redistribute or rename this project, review that guidance and do not imply official endorsement.

## License of this project

The code and documentation in this repository are distributed under the MIT License (see the root [LICENSE](LICENSE)) and are Copyright © 2026 ahillzhao-msn and contributors. DeepSeek Harness is a separate MIT-licensed project (Copyright © 2026 DeepSeek); its source is not included in this repository. Names, trademarks, and brand assets remain the property of their owners.
