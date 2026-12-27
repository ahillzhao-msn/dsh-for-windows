//! Standard Platform session and Platform API services for the Tauri shell.
//!
//! The Host publishes its account-scoped platform session over stdout. The shell
//! owns one hidden WebView2 platform context (the "platform session") and runs
//! allowlisted platform API calls inside that browser context. This provides the
//! account profile endpoint from the same authenticated browser session that the
//! platform web UI uses, instead of relying on a Node HTTP stack that the platform
//! edge rejects.
//!
//! Trust boundary:
//! - The session token is copied only into the platform window's isolated init
//!   script and into per-request fetch calls. It is never logged or sent to the
//!   main DSH document.
//! - Requests are accepted only for the exact platform origin and a fixed route
//!   allowlist. The platform window may navigate only within that origin.
//! - Every call is measured and logged with a sanitized URL and no request headers,
//!   token, response body, or query string.

use std::{
    collections::BTreeMap,
    io::Write,
    process::ChildStdin,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{
    webview::{NewWindowResponse, PageLoadEvent},
    AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use url::Url;

/// Marker used by the carrier for private Host <-> shell events on stdout.
pub(crate) const HOST_EVENT_PREFIX: &str = "DSH_TAURI_EVENT ";

static NEXT_PLATFORM_WINDOW: AtomicU64 = AtomicU64::new(1);

fn log(line: &str) {
    crate::append_log(&crate::host_log_path(), line);
}

fn sanitized_url(url: &Url) -> String {
    match url.host_str() {
        Some(host) => format!("{}://{}{}", url.scheme(), host, url.path()),
        None => format!("{}:{}", url.scheme(), url.path()),
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlatformSession {
    origin: String,
    token: String,
    user_id: Option<String>,
    embedded_page_dist: Option<String>,
    request_headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlatformApiRequest {
    method: String,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(crate) enum HostPlatformEvent {
    PlatformSession { session: Option<PlatformSession> },
    PlatformApiRequest { id: u64, request: PlatformApiRequest },
}

/// Parse one private carrier event line. Returns None when the line is ordinary
/// stdout/log output. Parse errors are deliberately reported without the line
/// contents because session events contain credentials.
pub(crate) fn parse_host_event(line: &str) -> Option<Result<HostPlatformEvent, String>> {
    line.strip_prefix(HOST_EVENT_PREFIX)
        .map(|payload| serde_json::from_str(payload).map_err(|_| "invalid platform event JSON".to_string()))
}

#[derive(Serialize)]
struct PlatformApiReply {
    #[serde(rename = "type")]
    kind: &'static str,
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<Vec<(String, String)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl PlatformApiReply {
    fn error(id: u64, message: impl Into<String>) -> Self {
        Self { kind: "platform-api-response", id, status: None, headers: None, body: None, error: Some(message.into()) }
    }
}

struct ActivePlatformWindow {
    label: String,
    window: WebviewWindow,
    session: PlatformSession,
    page_rx: mpsc::Receiver<Url>,
    message_rx: mpsc::Receiver<serde_json::Value>,
}

fn global_log(message: &str) {
    log(&format!("[platform-session] {message}"));
}

/// Deduplicate and classify the supported platform API routes. This mirrors the
/// allowlist in the carrier's PlatformApiRoute; both layers validate independently.
fn allowed_platform_api(session: &PlatformSession, request: &PlatformApiRequest) -> Result<Url, String> {
    if request.method.eq_ignore_ascii_case("GET") == false {
        return Err("method not allowed".into());
    }
    let url = Url::parse(&request.url).map_err(|_| "invalid URL".to_string())?;
    if url.username() != "" || url.password().is_some() {
        return Err("URL credentials are not allowed".into());
    }
    let origin = Url::parse(&session.origin).map_err(|_| "invalid platform origin".to_string())?;
    if url.scheme() != origin.scheme() || url.host_str() != origin.host_str() || url.port_or_known_default() != origin.port_or_known_default() {
        return Err("request origin does not match platform session".into());
    }
    if url.path() != "/auth-api/v0/users/current" {
        return Err("platform API route not allowed".into());
    }
    if !url.query().map(|query| query.is_empty()).unwrap_or(true) {
        return Err("platform API query is not allowed".into());
    }
    Ok(url)
}

/// Header names that browser fetch owns and that must never be copied from the
/// Host request into a page fetch.
fn is_browser_managed_header(name: &str) -> bool {
    matches!(name, "cookie" | "host" | "origin" | "referer" | "content-length" | "connection" | "transfer-encoding" | "accept-encoding" | "user-agent")
        || name.starts_with("sec-")
}

fn forward_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            if is_browser_managed_header(&lower) || value.contains('\r') || value.contains('\n') {
                None
            } else {
                Some((lower, value.clone()))
            }
        })
        .collect()
}

fn build_init_script(session: &PlatformSession, locale: &str) -> String {
    let origin = serde_json::to_string(&session.origin).unwrap_or_else(|_| "\"\"".into());
    let token = serde_json::to_string(&session.token).unwrap_or_else(|_| "\"\"".into());
    let locale = serde_json::to_string(locale).unwrap_or_else(|_| "\"zh_CN\"".into());
    format!(
        r#"(() => {{
  const origin = {origin};
  const token = {token};
  const locale = {locale};
  if (location.origin !== origin) return;
  try {{
    Object.defineProperty(window, 'dsh', {{
      configurable: false,
      enumerable: false,
      value: Object.freeze({{
        protocolVersion: 1,
        displayMode: 'embedded',
        getLocale: () => locale,
        onLocaleChange: () => () => {{}},
        getAuthToken: () => token
      }})
    }});
  }} catch (_) {{}}
}})();"#
    )
}

fn origin_of(session: &PlatformSession) -> Option<Url> {
    Url::parse(&session.origin).ok()
}

#[cfg(windows)]
fn attach_web_message_handler(window: &WebviewWindow, message_tx: mpsc::Sender<serde_json::Value>) {
    use webview2_com::{CoTaskMemPWSTR, WebMessageReceivedEventHandler};
    use windows_core::PWSTR;

    let attached = window.with_webview(move |platform| {
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                global_log(&format!("CoreWebView2 unavailable for API bridge: {error}"));
                return;
            }
        };
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_webview, args| {
            let Some(args) = args else { return Ok(()) };
            let mut raw = PWSTR(std::ptr::null_mut());
            let mut text = None;
            if unsafe { args.TryGetWebMessageAsString(&mut raw) }.is_ok() {
                text = Some(CoTaskMemPWSTR::from(raw).to_string());
            } else {
                let mut raw = PWSTR(std::ptr::null_mut());
                if unsafe { args.WebMessageAsJson(&mut raw) }.is_ok() {
                    text = Some(CoTaskMemPWSTR::from(raw).to_string());
                }
            }
            if let Some(text) = text {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    if value.get("channel").and_then(|item| item.as_str()) == Some("dsh-platform-api") {
                        let _ = message_tx.send(value);
                    }
                }
            }
            Ok(())
        }));
        unsafe {
            let mut token = 0;
            if let Err(error) = core.add_WebMessageReceived(&handler, &mut token) {
                global_log(&format!("web message observer attach failed: {error}"));
            }
        }
    });
    if let Err(error) = attached {
        global_log(&format!("could not attach web message observer: {error}"));
    }
}

#[cfg(not(windows))]
fn attach_web_message_handler(_window: &WebviewWindow, _message_tx: mpsc::Sender<serde_json::Value>) {}

fn create_platform_window(app: &AppHandle, session: PlatformSession) -> Result<ActivePlatformWindow, String> {
    let origin = origin_of(&session).ok_or_else(|| "invalid platform origin".to_string())?;
    let label = format!("platform-session-{}", NEXT_PLATFORM_WINDOW.fetch_add(1, Ordering::SeqCst));
    let mut url = origin.clone();
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);

    let (page_tx, page_rx) = mpsc::channel::<Url>();
    let (message_tx, message_rx) = mpsc::channel::<serde_json::Value>();
    let page_tx = Arc::new(Mutex::new(page_tx));
    let page_tx_loaded = Arc::clone(&page_tx);
    let allowed_origin = origin.clone();
    let allowed_origin_for_navigation = allowed_origin.clone();
    let init_script = build_init_script(&session, "zh_CN");
    // A secondary WebView2 window must reuse the main WebView2 environment options.
    // Creating it with different browser arguments attempts a second environment for
    // the same data directory and fails with WebView2 ERROR_INVALID_STATE.
    let browser_args = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .and_then(|window| window.additional_browser_args.clone());

    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title("DeepSeek Platform")
        .inner_size(1100.0, 800.0)
        .visible(false)
        .initialization_script(init_script);
    if let Some(args) = browser_args.as_deref() {
        builder = builder.additional_browser_args(args);
    }
    let window = builder
        .on_navigation(move |candidate| {
            candidate.scheme() == allowed_origin_for_navigation.scheme()
                && candidate.host_str() == allowed_origin_for_navigation.host_str()
                && candidate.port_or_known_default() == allowed_origin_for_navigation.port_or_known_default()
        })
        .on_new_window(|_url, _features| NewWindowResponse::<tauri::Wry>::Deny)
        .on_page_load(move |_window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let url = payload.url();
                let same_origin = url.scheme() == allowed_origin.scheme()
                    && url.host_str() == allowed_origin.host_str()
                    && url.port_or_known_default() == allowed_origin.port_or_known_default();
                if same_origin {
                    if let Ok(sender) = page_tx_loaded.lock() {
                        let _ = sender.send(url.clone());
                    }
                }
            }
        })
        .build()
        .map_err(|error| format!("platform window creation failed: {error}"))?;

    attach_web_message_handler(&window, message_tx);

    Ok(ActivePlatformWindow { label, window, session, page_rx, message_rx })
}

fn wait_until_loaded(active: &ActivePlatformWindow) -> Result<(), String> {
    loop {
        match active.page_rx.recv_timeout(Duration::from_secs(45)) {
            Ok(_) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err("platform page load timed out".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("platform window closed before load".into()),
        }
    }
}

fn eval_platform_api(
    active: &ActivePlatformWindow,
    id: u64,
    request: &PlatformApiRequest,
) -> Result<PlatformApiReply, String> {
    let url = allowed_platform_api(&active.session, request)?;
    let headers = forward_headers(&request.headers);
    let payload = serde_json::json!({ "url": url.as_str(), "headers": headers });
    let script = format!(
        r#"void (async () => {{
  const cfg = {payload};
  try {{
    const response = await fetch(cfg.url, {{
      method: 'GET',
      headers: cfg.headers,
      credentials: 'include',
      redirect: 'error',
      cache: 'no-store'
    }});
    const body = await response.text();
    const headers = [];
    response.headers.forEach((value, name) => headers.push([name, value]));
    window.chrome.webview.postMessage(JSON.stringify({{
      channel: 'dsh-platform-api', id: {id}, status: response.status, headers, body
    }}));
  }} catch (error) {{
    window.chrome.webview.postMessage(JSON.stringify({{
      channel: 'dsh-platform-api', id: {id}, error: String(error && error.message || error)
    }}));
  }}
}})();"#,
        payload = payload,
        id = id
    );
    active.window.eval(script).map_err(|error| format!("platform eval failed: {error}"))?;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("platform API request timed out".into());
        }
        match active.message_rx.recv_timeout(remaining) {
            Ok(value) => {
                if value.get("id").and_then(|item| item.as_u64()) != Some(id) {
                    continue;
                }
                if let Some(error) = value.get("error").and_then(|item| item.as_str()) {
                    return Err(format!("platform fetch failed: {error}"));
                }
                let status = value.get("status").and_then(|item| item.as_u64()).ok_or_else(|| "platform API response had no status".to_string())?;
                let body = value.get("body").and_then(|item| item.as_str()).unwrap_or("").to_string();
                let mut headers = Vec::new();
                if let Some(items) = value.get("headers").and_then(|item| item.as_array()) {
                    for pair in items {
                        let Some(name) = pair.get(0).and_then(|item| item.as_str()) else { continue };
                        let Some(value) = pair.get(1).and_then(|item| item.as_str()) else { continue };
                        let lower = name.to_ascii_lowercase();
                        if lower == "content-type" || lower == "content-length" || lower == "etag" || lower == "date" {
                            headers.push((lower, value.to_string()));
                        }
                    }
                }
                if status > u16::MAX as u64 {
                    return Err("platform API status out of range".into());
                }
                return Ok(PlatformApiReply {
                    kind: "platform-api-response",
                    id,
                    status: Some(status as u16),
                    headers: Some(headers),
                    body: Some(body),
                    error: None,
                });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err("platform API request timed out".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("platform window message channel closed".into()),
        }
    }
}

fn write_reply(stdin: &mut ChildStdin, reply: &PlatformApiReply) -> bool {
    let Ok(line) = serde_json::to_string(reply) else { return false };
    let written = stdin.write_all(line.as_bytes()).and_then(|_| stdin.write_all(b"\n")).and_then(|_| stdin.flush());
    written.is_ok()
}

/// Start the PlatformSession worker. It consumes Host platform events from the
/// carrier's stdout reader and forwards API responses back over the Node stdin pipe.
pub(crate) fn start_worker(app: AppHandle, rx: mpsc::Receiver<HostPlatformEvent>, mut stdin: Option<ChildStdin>) {
    thread::spawn(move || {
        let mut active: Option<ActivePlatformWindow> = None;
        let mut session: Option<PlatformSession> = None;
        while let Ok(event) = rx.recv() {
            match event {
                HostPlatformEvent::PlatformSession { session: next } => {
                    if next == session {
                        continue;
                    }
                    // Identity enrichment changes only userId; keep the already open
                    // platform document and its credentials-scoped storage alive.
                    let identity_only_change = match (session.as_ref(), next.as_ref()) {
                        (Some(current), Some(updated)) => {
                            current.origin == updated.origin
                                && current.token == updated.token
                                && current.embedded_page_dist == updated.embedded_page_dist
                                && current.request_headers == updated.request_headers
                        }
                        _ => false,
                    };
                    if identity_only_change {
                        session = next;
                        if let (Some(active), Some(current)) = (active.as_mut(), session.as_ref()) {
                            active.session = current.clone();
                        }
                        continue;
                    }
                    if let Some(old) = active.take() {
                        let _ = old.window.destroy();
                        global_log(&format!("window {} destroyed on session change", old.label));
                    }
                    session = next;
                    if let Some(current) = &session {
                        global_log(&format!("session available for {} (userId={})", sanitized_url(&Url::parse(&current.origin).unwrap_or_else(|_| Url::parse("https://invalid.invalid").unwrap())), current.user_id.as_deref().unwrap_or("unknown")));
                        let session_for_window = current.clone();
                        let app_for_window = app.clone();
                        let (tx, create_rx) = mpsc::channel();
                        let scheduled = app.run_on_main_thread(move || {
                            let _ = tx.send(create_platform_window(&app_for_window, session_for_window));
                        });
                        if let Err(error) = scheduled {
                            global_log(&format!("could not schedule platform window creation: {error}"));
                            continue;
                        }
                        match create_rx.recv_timeout(Duration::from_secs(30)) {
                            Ok(Ok(window)) => {
                                match wait_until_loaded(&window) {
                                    Ok(()) => {
                                        global_log(&format!("window {} loaded", window.label));
                                        active = Some(window);
                                    }
                                    Err(error) => {
                                        global_log(&format!("platform window did not load: {error}"));
                                        let _ = window.window.destroy();
                                    }
                                }
                            }
                            Ok(Err(error)) => global_log(&error),
                            Err(_) => global_log("platform window creation did not complete"),
                        }
                    } else {
                        global_log("platform session cleared");
                    }
                }
                HostPlatformEvent::PlatformApiRequest { id, request } => {
                    let started = Instant::now();
                    let reply = match active.as_ref() {
                        Some(window) => match eval_platform_api(window, id, &request) {
                            Ok(reply) => reply,
                            Err(error) => PlatformApiReply::error(id, error),
                        },
                        None => PlatformApiReply::error(id, "platform session unavailable"),
                    };
                    let status = reply.status.map(|value| value.to_string()).unwrap_or_else(|| "-".into());
                    let error = reply.error.as_deref().unwrap_or("");
                    log(&format!(
                        "[platform-api] GET {} status={} durationMs={} {}",
                        Url::parse(&request.url).map(|url| sanitized_url(&url)).unwrap_or_else(|_| "<invalid-url>".into()),
                        status,
                        started.elapsed().as_millis(),
                        if error.is_empty() { String::new() } else { format!("error={error}") }
                    ));
                    if let Some(pipe) = stdin.as_mut() {
                        if !write_reply(pipe, &reply) {
                            global_log("could not write platform API response to carrier");
                        }
                    }
                }
            }
        }
        if let Some(active) = active.take() {
            let _ = active.window.destroy();
        }
    });
}