//! The smurg desktop shell (DESIGN.md section 12). Thin on purpose:
//!
//! - finds the state directory and keeps one connection to the daemon's socket, starting `smurg daemon` when
//!   none answers (in the environment of the person's login shell, [`login_env`]) and reconnecting with backoff
//!   ([`supervisor`]);
//! - `request {op, params, id?}`: the shell adds the id (unless the webview retries with its own) and the owner
//!   auth, writes one line, and resolves with the result or rejects with `{code, message}` ([`bridge`]);
//! - forwards every event line to the webview as `smurg:event`, and every connection change as
//!   `smurg:connection`;
//! - hands `smurg://` links (invites) to the webview as `smurg:deep-link` (and `take_pending_link` for a link
//!   that started the app).
//!
//! The owner token stays on this side: it is read here and written into each request line here, and never
//! crosses into the webview.

pub mod bridge;
pub mod login_env;
pub mod protocol;
pub mod supervisor;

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

/// One local API request with the owner's auth.
#[tauri::command]
async fn request(
    shell: tauri::State<'_, Shell>,
    op: String,
    params: Option<Value>,
    id: Option<Value>,
) -> Result<Value, ErrorBody> {
    shell
        .supervisor
        .request(&op, params.unwrap_or(Value::Null), id)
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
        // First: a second launch (for example by a `smurg://` link on Linux) hands its arguments to this one.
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
            take_pending_link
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
                return Err(
                    "neither SMURG_HOME nor HOME is set: cannot find the smurg state directory".into(),
                );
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
