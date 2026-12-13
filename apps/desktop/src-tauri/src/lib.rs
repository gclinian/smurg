//! The smurg desktop shell (DESIGN.md section 12). Thin on purpose:
//!
//! - finds the state directory and keeps one connection to the daemon ([`local`]: its Unix socket, on Windows
//!   a port on 127.0.0.1 behind a handshake), starting `smurg daemon` when none answers (on Unix in the
//!   environment of the person's login shell, [`login_env`]) and reconnecting with backoff ([`supervisor`]);
//! - `request {op, params, id?, via?}`: the shell adds the id (unless the webview retries with its own) and the
//!   owner auth, writes one line, and resolves with the result or rejects with `{code, message}` ([`bridge`]);
//!   `via`, a machine id checked by the shell, hands the request to another computer of the owner's account;
//! - forwards every event line to the webview as `smurg:event`, and every connection change as
//!   `smurg:connection`;
//! - hands `smurg://` links (invites) to the webview as `smurg:deep-link` (and `take_pending_link` for a link
//!   that started the app);
//! - `open_url` opens a web address in the person's browser;
//! - `app_version` says this app's version, and `check_update` whether a newer release exists, by asking the
//!   smurg it would start as the daemon (`smurg update --check --json`; [`update`]): the shell has no HTTP
//!   client of its own.
//!
//! What differs between Unix and Windows is in [`os`] (and the transport in [`local`]).
//!
//! The owner token stays on this side: it is read here and written into each request line here, and never
//! crosses into the webview.

pub mod bridge;
pub mod local;
pub mod login_env;
pub mod os;
pub mod protocol;
pub mod supervisor;
pub mod update;

use std::sync::{Arc, Mutex};

use serde_json::Value;
use tauri::{Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::protocol::ErrorBody;
use crate::supervisor::{ConnectionState, Paths, Supervisor, default_starter, state_dir};

const MAIN_WINDOW: &str = "main";
const EVENT_DAEMON: &str = "smurg:event";
const EVENT_CONNECTION: &str = "smurg:connection";
const EVENT_DEEP_LINK: &str = "smurg:deep-link";

struct Shell {
    supervisor: Arc<Supervisor>,
    pending_link: Mutex<Option<String>>,
}

/// One local API request with the owner's auth; `via` names another computer of the account that runs it.
#[tauri::command]
async fn request(
    shell: tauri::State<'_, Shell>,
    op: String,
    params: Option<Value>,
    id: Option<Value>,
    via: Option<String>,
) -> Result<Value, ErrorBody> {
    shell
        .supervisor
        .request(&op, params.unwrap_or(Value::Null), id, via.as_deref())
        .await
}

/// The connection state now (the webview asks once on load; changes come as `smurg:connection`).
#[tauri::command]
fn connection_state(shell: tauri::State<'_, Shell>) -> ConnectionState {
    shell.supervisor.state()
}

/// The `smurg://` link that started the app or arrived before the webview listened, once.
#[tauri::command]
fn take_pending_link(shell: tauri::State<'_, Shell>) -> Option<String> {
    shell
        .pending_link
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

/// Opens an address in the person's browser (the relay's login page). The webview has no opener of its
/// own; this one takes `https` addresses, and `http` only on this computer (a dev relay).
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !browser_url_ok(&url) {
        return Err("only https addresses (or http on this computer) can be opened".into());
    }
    let mut opener = os::browser(&url);
    let mut child = opener
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", opener.get_program().to_string_lossy()))?;
    // Reaped in the background: the opener ends as soon as it has handed the address over.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// This app's version (the webview shows it, and compares the daemon's with it).
#[tauri::command]
fn app_version() -> &'static str {
    update::APP_VERSION
}

/// Whether a newer release exists, and where it is downloaded. Runs `smurg update --check --json` with the
/// smurg the shell would start as the daemon; at most [`update::CHECK_LIMIT`].
#[tauri::command]
async fn check_update() -> Result<update::UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(update::check)
        .await
        .map_err(|error| format!("the check failed: {error}"))?
}

/// True for an address [`open_url`] hands to the browser: `https://host…`, or `http://` on 127.0.0.1,
/// localhost or [::1]; at most 2048 printable ASCII characters, so nothing in it can be read as an
/// option or as a second argument.
pub fn browser_url_ok(url: &str) -> bool {
    if url.len() > 2048 || !url.bytes().all(|b| b.is_ascii_graphic()) {
        return false;
    }
    let host_of = |rest: &str| -> String {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        rest[..end].to_ascii_lowercase()
    };
    if let Some(rest) = url.strip_prefix("https://") {
        let host = host_of(rest);
        return !host.is_empty() && !host.starts_with([':', '@', '.']) && !host.contains('@');
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let host = host_of(rest);
        return ["127.0.0.1", "localhost", "[::1]"].iter().any(|h| {
            host == *h
                || host
                    .strip_prefix(h)
                    .and_then(|port| port.strip_prefix(':'))
                    .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        });
    }
    false
}

fn deliver_link(app: &tauri::AppHandle, url: String) {
    if !url.starts_with("smurg://") {
        return;
    }
    if let Some(shell) = app.try_state::<Shell>() {
        *shell
            .pending_link
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(url.clone());
    }
    let _ = app.emit_to(MAIN_WINDOW, EVENT_DEEP_LINK, url);
    focus_main(app);
}

fn focus_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn run() {
    let supervisor = Supervisor::new();
    let result = tauri::Builder::default()
        // First: a second launch (for example by a `smurg://` link on Linux and Windows) hands its arguments to
        // this one; with the "deep-link" feature the link reaches `on_open_url` below.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main(app)
        }))
        .plugin(tauri_plugin_deep_link::init())
        .manage(Shell {
            supervisor: supervisor.clone(),
            pending_link: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            request,
            connection_state,
            take_pending_link,
            open_url,
            app_version,
            check_update
        ])
        .setup(move |app| {
            let handle = app.handle().clone();

            // Registering the scheme writes desktop entries for the user; only installed (release) builds do it.
            #[cfg(all(not(debug_assertions), any(target_os = "linux", windows)))]
            let _ = app.deep_link().register_all();
            if let Ok(Some(urls)) = app.deep_link().get_current()
                && let Some(url) = urls.into_iter().next()
            {
                *app.state::<Shell>()
                    .pending_link
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(url.to_string());
            }
            let link_handle = handle.clone();
            app.deep_link().on_open_url(move |event| {
                if let Some(url) = event.urls().into_iter().next() {
                    deliver_link(&link_handle, url.to_string());
                }
            });

            let Some(dir) = state_dir() else {
                return Err(format!(
                    "neither SMURG_HOME nor {} is set: cannot find the smurg state directory",
                    os::HOME_VAR
                )
                .into());
            };
            let events = handle.clone();
            let states = handle.clone();
            tauri::async_runtime::spawn(supervisor.run(
                Paths::in_state_dir(&dir),
                default_starter(),
                Arc::new(move |event: Value| {
                    let _ = events.emit_to(MAIN_WINDOW, EVENT_DAEMON, event);
                }),
                Arc::new(move |state: ConnectionState| {
                    let _ = states.emit_to(MAIN_WINDOW, EVENT_CONNECTION, state);
                }),
            ));
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("smurg-desktop: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::browser_url_ok;

    #[test]
    fn only_web_addresses_reach_the_browser() {
        for ok in [
            "https://relay.smurg.ai/device?code=ABCD-EFGH",
            "https://example.com",
            "http://127.0.0.1:8787/device",
            "http://localhost:8787/device?code=X",
            "http://[::1]:8787/",
            "http://localhost",
        ] {
            assert!(browser_url_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "http://example.com/",
            "http://127.0.0.1.example.com/",
            "http://localhost.example.com/",
            "http://127.0.0.1:8787@example.com/",
            "http://localhost:x/",
            "https://",
            "https:///path",
            "https://user@example.com/",
            "file:///etc/passwd",
            "smurg://join",
            "javascript:alert(1)",
            "-a Calculator",
            "https://example.com/ --args",
            "https://example.com/\n",
            " https://example.com/",
        ] {
            assert!(!browser_url_ok(bad), "{bad:?}");
        }
        assert!(!browser_url_ok(&format!(
            "https://example.com/{}",
            "a".repeat(2048)
        )));
    }
}
