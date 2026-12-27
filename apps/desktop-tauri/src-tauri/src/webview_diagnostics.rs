//! Startup diagnostics for the main DSH WebView.
//!
//! An initialization script records main-frame startup milestones and installs a
//! narrow read-only RPC coalescer. The script sends only event names, paths,
//! counts, and durations back to the shell; it never sends request or response
//! bodies, headers, tokens, or query strings.

use std::{
    sync::OnceLock,
    time::Instant,
};

static START: OnceLock<Instant> = OnceLock::new();

pub(crate) const MAIN_INIT_SCRIPT: &str = include_str!("main-window-init.js");

pub(crate) fn init() {
    START.get_or_init(Instant::now);
}

fn elapsed_ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

fn append(line: &str) {
    crate::append_log(&crate::host_log_path(), line);
}

fn safe_path(value: &serde_json::Value) -> Option<String> {
    let path = value.as_str()?;
    if path.len() > 160 || !path.starts_with("/api/") {
        return None;
    }
    if !path.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '_' | '-' | '.')) {
        return None;
    }
    Some(path.to_string())
}

#[cfg(windows)]
pub(crate) fn attach(window: &tauri::WebviewWindow) {
    use webview2_com::{CoTaskMemPWSTR, WebMessageReceivedEventHandler};
    use windows_core::PWSTR;

    let attached = window.with_webview(move |platform| {
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                append(&format!("[startup-ui] web message observer unavailable: {error}"));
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
            let Some(text) = text else { return Ok(()) };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return Ok(()) };
            if value.get("channel").and_then(|item| item.as_str()) != Some("dsh-tauri-startup") {
                return Ok(());
            }
            let event = value.get("event").and_then(|item| item.as_str()).unwrap_or("unknown");
            match event {
                "document-start" | "dom-content-loaded" | "load" | "ui-input" | "connection-slow" | "init-error" => {
                    append(&format!("[startup-ui] +{}ms event={event}", elapsed_ms()));
                }
                "api-coalesced" => {
                    if let Some(paths) = value.get("paths").and_then(|item| item.as_object()) {
                        let mut parts = Vec::new();
                        for (path, count) in paths {
                            if parts.len() >= 8 { break; }
                            let safe = serde_json::Value::String(path.clone());
                            if let (Some(path), Some(count)) = (safe_path(&safe), count.as_u64()) {
                                parts.push(format!("{path}={count}"));
                            }
                        }
                        if !parts.is_empty() {
                            append(&format!("[startup-ui] +{}ms event=api-coalesced {}", elapsed_ms(), parts.join(" ")));
                        }
                    }
                }
                "api-complete" => {
                    if let Some(path) = value.get("path").and_then(safe_path) {
                        let ms = value.get("ms").and_then(|item| item.as_u64()).unwrap_or(0);
                        let status = value.get("status").and_then(|item| item.as_u64()).unwrap_or(0);
                        append(&format!("[startup-ui] +{}ms event=api-complete path={path} ms={ms} status={status}", elapsed_ms()));
                    }
                }
                "ws-open" | "ws-first-message" | "ws-close" => {
                    if let Some(path) = value.get("path").and_then(|item| item.as_str()) {
                        if path.len() <= 80 && path.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '_' | '-' | '.')) {
                            append(&format!("[startup-ui] +{}ms event={event} path={path}", elapsed_ms()));
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        }));
        unsafe {
            let mut token = 0;
            if let Err(error) = core.add_WebMessageReceived(&handler, &mut token) {
                append(&format!("[startup-ui] web message observer attach failed: {error}"));
            }
        }
    });
    if let Err(error) = attached {
        append(&format!("[startup-ui] could not attach web message observer: {error}"));
    }
}

#[cfg(not(windows))]
pub(crate) fn attach(_window: &tauri::WebviewWindow) {}
