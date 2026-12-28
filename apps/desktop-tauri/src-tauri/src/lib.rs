//! Tauri 2 desktop shell for DeepSeek Harness.
//!
//! Startup sequence: boot the official reserved `desktop` profile through the DSH
//! runtime and the real DSH_HOME, read the tokenized Host URL from stdout, then
//! navigate the WebView to it. Only the Electron shell is replaced: the DSH
//! runtime, desktop profile, plugins, configuration, and data stay those of the
//! installed DeepSeek Harness program.

use std::{
    env,
    fs::OpenOptions,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Mutex},
    thread,
    time::{Duration, Instant},
};

mod platform;
mod single_instance;
mod webview_diagnostics;

use tauri::{Manager, WindowEvent};
use url::Url;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(300);
const LOCAL_CONFIG_FILE: &str = "dsh-tauri.json";
/// Node entry that boots the official `desktop` profile with the DSH runtime.
const DESKTOP_CARRIER: &str = include_str!("../desktop-carrier.mjs");
/// Do not allocate a console window for the console-subsystem Node host.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// WebView2 tuning state for minimized windows.
#[derive(Default)]
struct WebviewTuning {
    suspended: AtomicBool,
}

/// Paths written next to the installed app so the packaged build can start
/// without DSH_TAURI_* environment variables. Environment variables still win.
#[derive(Default, serde::Deserialize)]
struct LocalConfig {
    #[serde(rename = "runtimeDir", default)]
    runtime_dir: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    home: Option<String>,
    #[serde(rename = "primaryRuntime", default)]
    primary_runtime: Option<String>,
    #[serde(default)]
    port: Option<u16>,
}

fn read_local_config() -> LocalConfig {
    let Some(path) = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(LOCAL_CONFIG_FILE)))
    else {
        return LocalConfig::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
            eprintln!(
                "dsh-tauri: ignoring invalid {}: {error}",
                quote_path(&path)
            );
            LocalConfig::default()
        }),
        Err(_) => LocalConfig::default(),
    }
}

/// Owns the Node host process for the lifetime of the Tauri window tree.
struct HostState {
    child: Mutex<Option<Child>>,
}

impl HostState {
    fn stop(&self) {
        let Ok(mut guard) = self.child.lock() else { return };
        let Some(mut child) = guard.take() else { return };
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for HostState {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A spawned host process whose authenticated URL has not been consumed yet.
struct PendingHost {
    child: Child,
    rx: mpsc::Receiver<String>,
    platform_rx: mpsc::Receiver<platform::HostPlatformEvent>,
    stdin: Option<ChildStdin>,
    host_log: PathBuf,
    started: Instant,
}

fn quote_path(path: &Path) -> String {
    path.display().to_string()
}

pub(crate) fn append_log(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

pub(crate) fn host_log_path() -> PathBuf {
    env::var_os("DSH_TAURI_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::temp_dir().join("dsh-tauri-host.log"))
}

#[cfg(windows)]
fn log_webview_tuning(message: &str) {
    append_log(&host_log_path(), &format!("[tauri-webview] {message}"));
}

/// Ask WebView2 to trim committed memory while the app is inactive.
#[cfg(windows)]
fn set_webview_memory_level(window: &tauri::WebviewWindow, low: bool) {
    let _ = window.with_webview(move |platform| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use windows_core::Interface;
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log_webview_tuning(&format!("CoreWebView2 unavailable: {error}"));
                return;
            }
        };
        let Ok(level) = core.cast::<ICoreWebView2_19>() else {
            return;
        };
        let target = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        if let Err(error) = unsafe { level.SetMemoryUsageTargetLevel(target) } {
            log_webview_tuning(&format!("memory target level unavailable: {error}"));
        } else {
            log_webview_tuning(&format!("memory target level -> {}", if low { "low" } else { "normal" }));
        }
    });
}

/// Hide and suspend the WebView while the window is minimized.
#[cfg(windows)]
fn suspend_webview(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|platform| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        };
        use webview2_com::TrySuspendCompletedHandler;
        use windows_core::Interface;
        let controller = platform.controller();
        if let Err(error) = unsafe { controller.SetIsVisible(false) } {
            log_webview_tuning(&format!("could not hide WebView for suspension: {error}"));
            return;
        }
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log_webview_tuning(&format!("CoreWebView2 unavailable: {error}"));
                return;
            }
        };
        if let Ok(level) = core.cast::<ICoreWebView2_19>() {
            let _ = unsafe { level.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW) };
        }
        let Ok(suspendable) = core.cast::<ICoreWebView2_3>() else {
            return;
        };
        let handler = TrySuspendCompletedHandler::create(Box::new(|result, suspended| {
            if let Err(error) = result {
                log_webview_tuning(&format!("WebView suspension failed: {error}"));
            } else {
                log_webview_tuning(&format!("suspended={suspended}"));
            }
            Ok(())
        }));
        if let Err(error) = unsafe { suspendable.TrySuspend(&handler) } {
            log_webview_tuning(&format!("TrySuspend call failed: {error}"));
        }
    });
}

/// Resume a suspended WebView after the window is restored.
#[cfg(windows)]
fn resume_webview(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|platform| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use windows_core::Interface;
        let controller = platform.controller();
        let _ = unsafe { controller.SetIsVisible(true) };
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log_webview_tuning(&format!("CoreWebView2 unavailable: {error}"));
                return;
            }
        };
        if let Ok(suspendable) = core.cast::<ICoreWebView2_3>() {
            if let Err(error) = unsafe { suspendable.Resume() } {
                log_webview_tuning(&format!("WebView resume failed: {error}"));
            } else {
                log_webview_tuning("resumed");
            }
        }
        if let Ok(level) = core.cast::<ICoreWebView2_19>() {
            let _ = unsafe { level.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL) };
        }
    });
}

fn find_login_url(line: &str) -> Option<String> {
    for prefix in ["http://127.0.0.1:", "http://localhost:"] {
        if let Some(start) = line.find(prefix) {
            let candidate = &line[start..];
            let end = candidate
                .find(|c: char| c.is_whitespace() || c == '\r' || c == '\n')
                .unwrap_or(candidate.len());
            let candidate = &candidate[..end];
            if candidate.contains("token=") {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn resolve_path(
    var: &str,
    local_value: Option<&str>,
    local_key: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(value) = env::var_os(var).filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(value));
    }
    if let Some(value) = local_value.filter(|value| !value.trim().is_empty()) {
        return Ok(PathBuf::from(value));
    }
    Err(format!(
        "{var} is not set and {LOCAL_CONFIG_FILE} next to the app has no '{local_key}' entry"
    )
    .into())
}

fn wait_for_login_url(
    rx: &mpsc::Receiver<String>,
    log_path: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "official DSH host did not print a login URL within {}s; see {}",
                STARTUP_TIMEOUT.as_secs(),
                quote_path(log_path)
            )
            .into());
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if let Some(url) = find_login_url(&line) {
                    append_log(log_path, "[tauri] captured tokenized DSH login URL (value not persisted)");
                    return Ok(url);
                }
                if !line.trim().is_empty() {
                    append_log(log_path, &line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "timed out waiting for official DSH host; see {}",
                    quote_path(log_path)
                )
                .into());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "official DSH host exited before publishing its login URL; see {}",
                    quote_path(log_path)
                )
                .into());
            }
        }
    }
}

fn prepare_host_inner() -> Result<PendingHost, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let local = read_local_config();
    let runtime = resolve_path(
        "DSH_TAURI_RUNTIME_DIR",
        local.runtime_dir.as_deref(),
        "runtimeDir",
    )?;
    let node = resolve_path("DSH_TAURI_NODE", local.node.as_deref(), "node")?;
    let home = resolve_path("DSH_TAURI_HOME", local.home.as_deref(), "home")?;
    let host_log = host_log_path();

    if let Some(parent) = host_log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&host_log, "");
    append_log(&host_log, "[tauri] starting the DSH desktop profile carrier");

    let install_anchor = runtime
        .join("node_modules")
        .join("@deepseek-ai")
        .join("dsh")
        .join("package.json");
    if !install_anchor.is_file() {
        return Err(format!(
            "missing official DSH runtime package: {}",
            quote_path(&install_anchor)
        )
        .into());
    }

    let primary_runtime = env::var_os("DSH_TAURI_PRIMARY_RUNTIME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            local
                .primary_runtime
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
        });
    let profile_dir = home.join("profiles").join("desktop");
    let cwd = if profile_dir.is_dir() {
        profile_dir
    } else {
        runtime.clone()
    };

    let requested_port: u16 = env::var("DSH_TAURI_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .or(local.port)
        .unwrap_or(0);

    let mut command = Command::new(&node);
    command
        .arg("--max-semi-space-size=16")
        .arg("--input-type=module")
        .arg("--eval")
        .arg(DESKTOP_CARRIER);

    command
        .current_dir(&cwd)
        .env("DSH_TAURI_RUNTIME_DIR", &runtime)
        .env("DSH_TAURI_HOME", &home)
        .env("DSH_TAURI_PORT", requested_port.to_string())
        .env("DSH_HOME", &home)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            OpenOptions::new().create(true).append(true).open(&host_log)?,
        ));
    if let Some(primary_runtime) = &primary_runtime {
        command.env("DSH_PRIMARY_RUNTIME", primary_runtime);
    }
    // Keep V8 new-space growth bounded for the host and every Node child it spawns.
    let mut node_options = env::var_os("NODE_OPTIONS")
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !node_options.contains("--max-semi-space-size") {
        if !node_options.trim().is_empty() {
            node_options.push(' ');
        }
        node_options.push_str("--max-semi-space-size=16");
        command.env("NODE_OPTIONS", node_options);
    }
    // Reuse V8 compilation caches for the host and its Node children across launches.
    if env::var_os("NODE_COMPILE_CACHE").is_none() {
        if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
            let cache = PathBuf::from(local_app_data)
                .join("DSH Tauri")
                .join("node-compile-cache");
            let _ = std::fs::create_dir_all(&cache);
            command.env("NODE_COMPILE_CACHE", cache);
        }
    }

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    append_log(
        &host_log,
        &format!(
            "[tauri] node={} runtime={} home={} port={requested_port}",
            quote_path(&node),
            quote_path(&runtime),
            quote_path(&home)
        ),
    );
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start official DSH host ({}): {error}", quote_path(&node)))?;
    if child.id() != 0 {
        append_log(
            &host_log,
            &format!("[tauri] host process spawned at {} ms", started.elapsed().as_millis()),
        );
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("official DSH host has no stdout pipe".into());
    };
    let stdin = child.stdin.take();

    let (tx, rx) = mpsc::channel::<String>();
    let (platform_tx, platform_rx) = mpsc::channel::<platform::HostPlatformEvent>();
    let reader_log = host_log.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(parsed) = platform::parse_host_event(&line) {
                match parsed {
                    Ok(event) => { let _ = platform_tx.send(event); }
                    Err(error) => append_log(&reader_log, &format!("[tauri] {error}")),
                }
                continue;
            }
            if find_login_url(&line).is_some() {
                // Send the full URL to the window only; do not persist the credential in the log.
                let _ = tx.send(line);
            } else {
                append_log(&reader_log, &line);
                let _ = tx.send(line);
            }
        }
    });

    Ok(PendingHost { child, rx, platform_rx, stdin, host_log, started })
}

fn prepare_host() -> Result<PendingHost, String> {
    prepare_host_inner().map_err(|error| error.to_string())
}

fn set_splash_error(window: &tauri::WebviewWindow, message: &str) {
    if let Ok(message_json) = serde_json::to_string(message) {
        let _ = window.eval(format!(
            "(() => {{ const p = document.querySelector('p'); if (p) p.textContent = {message_json}; const spinner = document.querySelector('.spinner'); if (spinner) spinner.style.display = 'none'; }})()"
        ));
    }
}

fn show_splash_error(app_handle: &tauri::AppHandle, message: String) {
    let error_app = app_handle.clone();
    if let Err(error) = app_handle.run_on_main_thread(move || {
        if let Some(window) = error_app.get_webview_window("main") {
            set_splash_error(&window, &message);
        }
    }) {
        eprintln!("dsh-tauri: could not schedule startup error display: {error}");
    }
}

fn attach_host(
    app: &mut tauri::App,
    pending: PendingHost,
) -> Result<(), Box<dyn std::error::Error>> {
    let PendingHost { child, rx, platform_rx, stdin, host_log, started } = pending;
    app.manage(HostState { child: Mutex::new(Some(child)) });
    let app_handle = app.handle().clone();
    platform::start_worker(app.handle().clone(), platform_rx, stdin);
    thread::spawn(move || match wait_for_login_url(&rx, &host_log) {
        Ok(login_url) => {
            append_log(
                &host_log,
                &format!("[tauri] host ready after {} ms", started.elapsed().as_millis()),
            );
            match Url::parse(&login_url) {
                Ok(url) => {
                    let nav_app = app_handle.clone();
                    let nav_log = host_log.clone();
                    let scheduled = app_handle.run_on_main_thread(move || {
                        let Some(window) = nav_app.get_webview_window("main") else {
                            append_log(&nav_log, "[tauri] main Tauri WebviewWindow is missing");
                            nav_app.state::<HostState>().stop();
                            return;
                        };
                        match window.navigate(url) {
                            Ok(()) => append_log(
                                &nav_log,
                                &format!(
                                    "[tauri] WebView navigation requested at {} ms",
                                    started.elapsed().as_millis()
                                ),
                            ),
                            Err(error) => {
                                append_log(
                                    &nav_log,
                                    &format!("[tauri] could not navigate the Tauri WebView to DSH: {error}"),
                                );
                                set_splash_error(&window, &format!("启动失败：{error}"));
                                nav_app.state::<HostState>().stop();
                            }
                        }
                    });
                    if let Err(error) = scheduled {
                        append_log(
                            &host_log,
                            &format!("[tauri] could not schedule WebView navigation: {error}"),
                        );
                        show_splash_error(
                            &app_handle,
                            format!("启动失败：{error}"),
                        );
                        app_handle.state::<HostState>().stop();
                    }
                    // Keep the reader pipe drained for the whole host lifetime.
                    while rx.recv().is_ok() {}
                }
                Err(error) => {
                    append_log(&host_log, &format!("[tauri] invalid DSH login URL from host: {error}"));
                    show_splash_error(&app_handle, format!("启动失败：{error}"));
                    app_handle.state::<HostState>().stop();
                }
            }
        }
        Err(error) => {
            append_log(&host_log, &format!("[tauri] host startup failed: {error}"));
            show_splash_error(&app_handle, format!("启动失败：{error}"));
            app_handle.state::<HostState>().stop();
        }
    });
    Ok(())
}

/// URL sanitized for diagnostics: no query, fragment, or embedded credentials.
fn sanitized_navigation_url(url: &Url) -> String {
    match url.host_str() {
        Some(host) => format!("{}://{}{}", url.scheme(), host, url.path()),
        None => format!("{}:{}", url.scheme(), url.path()),
    }
}

/// A document that belongs to the local DSH shell or the loopback DSH Host.
fn is_local_web_url(url: &Url) -> bool {
    if matches!(url.scheme(), "tauri" | "about" | "data" | "blob") {
        return true;
    }
    matches!(url.host_str(), Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("tauri.localhost"))
}

/// Central navigation policy for external pages. The external browser owns page
/// credentials and rendering; the WebView only keeps the local DSH application.
fn open_external_browser(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") || url.username() != "" || url.password().is_some() {
        return false;
    }
    append_log(
        &host_log_path(),
        &format!(
            "[tauri-navigation] external URL opened in system browser: {}",
            sanitized_navigation_url(url)
        ),
    );
    #[cfg(windows)]
    {
        Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(url.as_str())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        Command::new(opener).arg(url.as_str()).spawn().is_ok()
    }
}

/// Reuse the single PlatformView window for pages on the same origin as the
/// active PlatformSession. Returns false when no matching session window exists,
/// in which case the caller falls back to the system browser.
fn show_platform_view(app: &tauri::AppHandle, url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") || url.username() != "" || url.password().is_some() {
        return false;
    }
    let requested_origin = url.origin();
    let candidate = app.webview_windows().into_iter().find(|(label, window)| {
        label.starts_with("platform-session-")
            && window.url().map(|current| current.origin() == requested_origin).unwrap_or(false)
    });
    let Some((_label, window)) = candidate else { return false };
    if window.url().map(|current| current.as_str() != url.as_str()).unwrap_or(true) {
        let _ = window.navigate(url.clone());
    }
    let _ = window.show();
    let _ = window.set_focus();
    set_webview_memory_level(&window, false);
    append_log(
        &host_log_path(),
        &format!("[tauri-navigation] PlatformView opened in app: {}", sanitized_navigation_url(url)),
    );
    true
}

fn allow_main_navigation(url: &Url, app: &tauri::AppHandle) -> bool {
    if is_local_web_url(url) {
        return true;
    }
    if matches!(url.scheme(), "http" | "https") {
        if show_platform_view(app, url) {
            return false;
        }
        let _ = open_external_browser(url);
    }
    false
}

/// Window.open policy: keep local popups (browser-login callback window) in
/// WebView2, route platform pages to the single PlatformView, and hand other
/// external pages to the system browser.
fn handle_new_window_request(url: Url, app: &tauri::AppHandle) -> tauri::webview::NewWindowResponse<tauri::Wry> {
    if is_local_web_url(&url) {
        return tauri::webview::NewWindowResponse::Allow;
    }
    if matches!(url.scheme(), "http" | "https") {
        if show_platform_view(app, &url) {
            return tauri::webview::NewWindowResponse::Deny;
        }
        let _ = open_external_browser(&url);
    }
    tauri::webview::NewWindowResponse::Deny
}

fn create_main_window(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned()
        .ok_or("main Tauri window configuration is missing")?;
    let navigation_app = app.handle().clone();
    let new_window_app = app.handle().clone();
    let window = tauri::WebviewWindowBuilder::from_config(app, &config)?
        .initialization_script(webview_diagnostics::MAIN_INIT_SCRIPT)
        .on_navigation(move |url| allow_main_navigation(url, &navigation_app))
        .on_new_window(move |url, _features| handle_new_window_request(url, &new_window_app))
        .build()?;
    webview_diagnostics::attach(&window);
    Ok(())
}
/// Build and run the Tauri shell.
pub fn run() {
    webview_diagnostics::init();
    if env::var_os("DSH_TAURI_ALLOW_MULTI").is_none() && !single_instance::acquire() {
        single_instance::focus_existing();
        return;
    }
    // Start the host before building the window so its boot overlaps WebView2 initialization.
    let prepared_host = prepare_host();
    let app = tauri::Builder::default()
        .setup(move |app| {
            app.manage(WebviewTuning::default());
            create_main_window(app)?;
            match prepared_host {
                Ok(pending) => {
                    attach_host(app, pending)?;
                }
                Err(error) => {
                    eprintln!("dsh-tauri: {error}");
                    app.manage(HostState { child: Mutex::new(None) });
                    if let Some(window) = app.get_webview_window("main") {
                        set_splash_error(&window, &format!("启动失败：{error}"));
                    }
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the DSH Tauri shell");

    app.run(|app_handle, event| match event {
        tauri::RunEvent::Exit => {
            app_handle.state::<HostState>().stop();
        }
        tauri::RunEvent::WindowEvent { label, event, .. } if label.starts_with("platform-session-") => match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                if let Some(window) = app_handle.get_webview_window(&label) {
                    let _ = window.hide();
                    set_webview_memory_level(&window, true);
                }
            }
            _ => {}
        },
        tauri::RunEvent::WindowEvent { label, event, .. } if label == "main" => match event {
            WindowEvent::CloseRequested { .. } => {
                for (window_label, window) in app_handle.webview_windows() {
                    if window_label.starts_with("platform-session-") {
                        let _ = window.destroy();
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                if let Some(window) = app_handle.get_webview_window("main") {
                    set_webview_memory_level(&window, !focused);
                }
            }
            WindowEvent::Resized(_) => {
                if let Some(window) = app_handle.get_webview_window("main") {
                    let minimized = window.is_minimized().unwrap_or(false);
                    let tuning = app_handle.state::<WebviewTuning>();
                    let was_suspended = tuning.suspended.swap(minimized, Ordering::SeqCst);
                    if minimized != was_suspended {
                        if minimized {
                            suspend_webview(&window);
                        } else {
                            resume_webview(&window);
                        }
                    }
                }
            }
            _ => {}
        },
        _ => {}
    });
}
