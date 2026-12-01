//! The smurg plugin for Claude Code (section 7, 9): `.claude-plugin/plugin.json`, `skills/smurg/SKILL.md`
//! (the stub) and `hooks/hooks.json` (exec form: the absolute path of `smurg` with `["hook", "<event>"]`).
//!
//! It is written to two places with the same content, at every start of the daemon (so the hooks name
//! the running executable):
//!
//! - `plugin/`, passed with `claude --plugin-dir` to every session smurg starts; no global file is touched;
//! - `marketplace/smurg/`, under a marketplace file, for a person's own Claude Code (`smurg plugin
//!   install` runs `claude plugin marketplace add` and `claude plugin install smurg@smurg`).
//!
//! The two have one name and one content on purpose: Claude Code registers the hooks of only one of two
//! enabled plugins of the same name, so a session smurg started on a machine where the plugin is also
//! installed runs each hook once, whichever copy Claude Code picks. `smurg hook` finds out by itself
//! what it speaks for: the session smurg started (its variables), else the registered session of its
//! Claude Code (the link file), else nothing.

use crate::{Daemon, StatePaths};
use serde_json::{Value, json};
use smurg_proto::local::HookEvent;
use std::path::Path;

/// The hook time cap Claude Code applies, in seconds.
pub const HOOK_TIMEOUT_SECS: u64 = 5;

/// How long the `asyncRewake` hook of a registered session may wait for mail, in seconds (30 days;
/// Claude Code ends the hook after this, and the next `Stop` or `SessionStart` starts a new one).
pub const WAIT_TIMEOUT_SECS: u64 = 30 * 24 * 3600;

/// The `hooks/hooks.json` for a `smurg` executable: one hook per event of [`HookEvent::ALL`], and
/// `smurg hook wait` as an `asyncRewake` hook on `Stop` and `SessionStart`. That one is for a
/// registered session (a Claude Code its person started): it runs in the background while the session
/// is idle and wakes Claude Code (exit code 2, the fixed note on stderr) when mail has arrived. In a
/// session smurg started it ends at once: the note is typed there.
pub fn hooks_json(smurg_exe: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for ev in HookEvent::ALL {
        let handler = json!({
            "type": "command",
            "command": smurg_exe,
            "args": ["hook", ev.as_str()],
            "timeout": HOOK_TIMEOUT_SECS,
        });
        let mut handlers = vec![handler];
        if matches!(ev, HookEvent::Stop | HookEvent::SessionStart) {
            handlers.push(json!({
                "type": "command",
                "command": smurg_exe,
                "args": ["hook", "wait"],
                "asyncRewake": true,
                "timeout": WAIT_TIMEOUT_SECS,
            }));
        }
        let group = match ev {
            HookEvent::PreToolUse | HookEvent::PostToolUse | HookEvent::PermissionRequest => {
                json!({ "matcher": "*", "hooks": handlers })
            }
            _ => json!({ "hooks": handlers }),
        };
        hooks.insert(ev.as_str().to_string(), json!([group]));
    }
    json!({
        "description": "smurg: session status for the smurg app, and the wake for smurg mail",
        "hooks": Value::Object(hooks),
    })
}

/// The name of the marketplace and of its one plugin (`claude plugin install smurg@smurg`).
pub const MARKETPLACE_NAME: &str = "smurg";

/// The files of the plugin in `dir`.
fn plugin_files(dir: &Path, smurg_exe: &str, skill_stub: &str) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let manifest = json!({
        "name": "smurg",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Talk to other agents and give them tasks through smurg, across computers.",
    });
    vec![
        (dir.join(".claude-plugin/plugin.json"), pretty(&manifest)),
        (dir.join("skills/smurg/SKILL.md"), skill_stub.as_bytes().to_vec()),
        (dir.join("hooks/hooks.json"), pretty(&hooks_json(smurg_exe))),
    ]
}

/// Writes the marketplace directory for a person's own Claude Code: `.claude-plugin/marketplace.json`
/// and the plugin `smurg/`. The daemon writes it at every start and `smurg plugin install` before it
/// installs, so the hooks name the executable in use; Claude Code reads a local marketplace's plugin
/// in place.
pub fn write_marketplace(paths: &StatePaths, smurg_exe: &str, skill_stub: &str) -> std::io::Result<()> {
    let market = json!({
        "name": MARKETPLACE_NAME,
        "owner": { "name": "smurg" },
        "plugins": [{
            "name": "smurg",
            "source": "./smurg",
            "description": "Talk to other agents and give them tasks through smurg, across computers.",
        }],
    });
    let mut files = plugin_files(&paths.marketplace_plugin(), smurg_exe, skill_stub);
    files.push((
        paths.marketplace().join(".claude-plugin/marketplace.json"),
        pretty(&market),
    ));
    for (path, bytes) in files {
        crate::util::write_atomic(&path, &bytes)?;
    }
    Ok(())
}

/// Writes both plugin directories (at every start, so the hooks name the running executable).
pub(crate) async fn write_plugin(d: &Daemon) -> std::io::Result<()> {
    let exe = d.config().smurg_exe.to_string_lossy().into_owned();
    let stub = d.config().skill_stub.clone();
    for (path, bytes) in plugin_files(&d.paths().plugin(), &exe, &stub) {
        d.persist.write_now(path, bytes).await?;
    }
    let paths = d.paths().clone();
    tokio::task::spawn_blocking(move || write_marketplace(&paths, &exe, &stub))
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
}

fn pretty(v: &Value) -> Vec<u8> {
    let mut b = serde_json::to_vec_pretty(v).unwrap_or_default();
    b.push(b'\n');
    b
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn hooks_shape() {
        let v = hooks_json("/opt/smurg/bin/smurg");
        let h = &v["hooks"];
        for ev in HookEvent::ALL {
            let g = &h[ev.as_str()][0];
            let c = &g["hooks"][0];
            assert_eq!(c["type"], "command");
            assert_eq!(c["command"], "/opt/smurg/bin/smurg");
            assert_eq!(c["args"], json!(["hook", ev.as_str()]));
            assert_eq!(c["timeout"], 5);
            assert!(c.get("asyncRewake").is_none());
        }
        assert_eq!(h["PreToolUse"][0]["matcher"], "*");
        assert!(h["Stop"][0].get("matcher").is_none());
        assert_eq!(h.as_object().unwrap().len(), 8);
        // the wake of a registered session: on the two events after which a session is idle
        for ev in HookEvent::ALL {
            let list = h[ev.as_str()][0]["hooks"].as_array().unwrap();
            if matches!(ev, HookEvent::Stop | HookEvent::SessionStart) {
                assert_eq!(list.len(), 2, "{ev:?}");
                assert_eq!(list[1]["args"], json!(["hook", "wait"]));
                assert_eq!(list[1]["asyncRewake"], true);
                assert_eq!(list[1]["timeout"], WAIT_TIMEOUT_SECS);
            } else {
                assert_eq!(list.len(), 1, "{ev:?}");
            }
        }
    }

    #[test]
    fn both_places_hold_the_same_plugin() {
        let a = plugin_files(Path::new("/a"), "/opt/smurg", "stub");
        let b = plugin_files(Path::new("/b"), "/opt/smurg", "stub");
        assert_eq!(a.len(), 3);
        for ((pa, ba), (pb, bb)) in a.iter().zip(&b) {
            assert_eq!(pa.strip_prefix("/a").unwrap(), pb.strip_prefix("/b").unwrap());
            assert_eq!(ba, bb);
        }
    }
}
