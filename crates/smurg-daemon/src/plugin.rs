//! The smurg plugin for Claude Code (section 7, 9): `.claude-plugin/plugin.json`, `skills/smurg/SKILL.md`
//! (the stub), `hooks/hooks.json` (exec form: the absolute path of `smurg` with `["hook", "<event>"]`)
//! and `bin/smurg` (a script that runs that `smurg`; Claude Code puts it on the Bash tool's `PATH`).
//!
//! It is written to two places with the same content, at every start of the daemon (so the hooks name
//! the running executable):
//!
//! - `plugin/`, passed with `claude --plugin-dir` to every session smurg starts; no global file is touched;
//! - `marketplace/smurg/`, under a marketplace file, for a person's own Claude Code (`smurg setup` or
//!   `smurg plugin install` runs `claude plugin marketplace add` and `claude plugin install smurg@smurg`).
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

/// `bin/smurg`: a script that runs this smurg. Claude Code puts a loaded plugin's `bin/` on the `PATH`
/// of its Bash tool, so `smurg check` works where the folder of `smurg` is not on the `PATH`.
pub fn bin_script(smurg_exe: &str) -> String {
    format!("#!/bin/sh\nexec '{}' \"$@\"\n", smurg_exe.replace('\'', "'\\''"))
}

/// The mode of `bin/smurg`.
const BIN_MODE: u32 = 0o755;
/// The mode of the plugin's other files.
const FILE_MODE: u32 = 0o600;

/// A file of the plugin: where, what, and its mode.
type PluginFile = (std::path::PathBuf, Vec<u8>, u32);

/// The files of the plugin in `dir`.
fn plugin_files(dir: &Path, smurg_exe: &str, skill_stub: &str) -> Vec<PluginFile> {
    let manifest = json!({
        "name": "smurg",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Talk to other agents and give them tasks through smurg, across computers.",
    });
    vec![
        (
            dir.join(".claude-plugin/plugin.json"),
            pretty(&manifest),
            FILE_MODE,
        ),
        (
            dir.join("skills/smurg/SKILL.md"),
            skill_stub.as_bytes().to_vec(),
            FILE_MODE,
        ),
        (
            dir.join("hooks/hooks.json"),
            pretty(&hooks_json(smurg_exe)),
            FILE_MODE,
        ),
        (
            dir.join("bin/smurg"),
            bin_script(smurg_exe).into_bytes(),
            BIN_MODE,
        ),
    ]
}

/// Sets the mode of a written plugin file when it is not the default one.
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if mode == FILE_MODE {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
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
        FILE_MODE,
    ));
    for (path, bytes, mode) in files {
        crate::util::write_atomic(&path, &bytes)?;
        set_mode(&path, mode)?;
    }
    Ok(())
}

/// Writes both plugin directories (at every start, so the hooks name the running executable).
pub(crate) async fn write_plugin(d: &Daemon) -> std::io::Result<()> {
    let exe = d.config().smurg_exe.to_string_lossy().into_owned();
    let stub = d.config().skill_stub.clone();
    for (path, bytes, mode) in plugin_files(&d.paths().plugin(), &exe, &stub) {
        d.persist.write_now(path.clone(), bytes).await?;
        set_mode(&path, mode)?;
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
        assert_eq!(a.len(), 4);
        for ((pa, ba, ma), (pb, bb, mb)) in a.iter().zip(&b) {
            assert_eq!(pa.strip_prefix("/a").unwrap(), pb.strip_prefix("/b").unwrap());
            assert_eq!(ba, bb);
            assert_eq!(ma, mb);
        }
        let (_, bin, mode) = a.iter().find(|(p, _, _)| p.ends_with("bin/smurg")).unwrap();
        assert_eq!(*mode, 0o755);
        assert_eq!(
            String::from_utf8_lossy(bin),
            "#!/bin/sh\nexec '/opt/smurg' \"$@\"\n"
        );
        // A quote in the path is escaped for sh.
        assert_eq!(
            bin_script("/o'k/smurg"),
            "#!/bin/sh\nexec '/o'\\''k/smurg' \"$@\"\n"
        );
    }
}
