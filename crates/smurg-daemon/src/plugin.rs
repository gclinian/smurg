//! The Claude Code plugin directory under the state directory (section 7, 9): `.claude-plugin/plugin.json`,
//! `skills/smurg/SKILL.md` (the stub) and `hooks/hooks.json` (exec form: the absolute path of `smurg`
//! with `["hook", "<event>"]`). It is passed with `claude --plugin-dir`; no global file is touched.

use crate::Daemon;
use serde_json::{Value, json};
use smurg_proto::local::HookEvent;

/// The hook time cap Claude Code applies, in seconds.
pub const HOOK_TIMEOUT_SECS: u64 = 5;

/// The `hooks/hooks.json` for a `smurg` executable.
pub fn hooks_json(smurg_exe: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for ev in HookEvent::ALL {
        let handler = json!({
            "type": "command",
            "command": smurg_exe,
            "args": ["hook", ev.as_str()],
            "timeout": HOOK_TIMEOUT_SECS,
        });
        let group = match ev {
            HookEvent::PreToolUse | HookEvent::PostToolUse | HookEvent::PermissionRequest => {
                json!({ "matcher": "*", "hooks": [handler] })
            }
            _ => json!({ "hooks": [handler] }),
        };
        hooks.insert(ev.as_str().to_string(), json!([group]));
    }
    json!({
        "description": "smurg: session status for the smurg app, and the wake for smurg mail",
        "hooks": Value::Object(hooks),
    })
}

/// Writes the plugin directory (at every start, so the hooks name the running executable).
pub(crate) async fn write_plugin(d: &Daemon) -> std::io::Result<()> {
    let dir = d.paths().plugin();
    let exe = d.config().smurg_exe.to_string_lossy().into_owned();
    let manifest = json!({
        "name": "smurg",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Talk to other agents and give them tasks through smurg, across computers.",
    });
    let files = [
        (dir.join(".claude-plugin/plugin.json"), pretty(&manifest)),
        (
            dir.join("skills/smurg/SKILL.md"),
            d.config().skill_stub.clone().into_bytes(),
        ),
        (dir.join("hooks/hooks.json"), pretty(&hooks_json(&exe))),
    ];
    for (path, bytes) in files {
        d.persist.write_now(path, bytes).await?;
    }
    Ok(())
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
        }
        assert_eq!(h["PreToolUse"][0]["matcher"], "*");
        assert!(h["Stop"][0].get("matcher").is_none());
        assert_eq!(h.as_object().unwrap().len(), 8);
    }
}
