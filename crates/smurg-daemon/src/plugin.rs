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
//!
//! Section 7b: two more folders for the other agents, written at the same time. `codex-marketplace/`
//! is a Codex marketplace of one plugin (`.agents/plugins/marketplace.json`, `plugins/smurg/` with
//! `.codex-plugin/plugin.json`, `hooks/hooks.json` and `skills/smurg/SKILL.md`); `agy-plugin/` is an
//! Antigravity plugin (`plugin.json`, `hooks.json` at its root, `skills/smurg/SKILL.md`). Their hooks
//! are one shell command line each, `<smurg> hook <event> --agent codex|antigravity`, and they have
//! no `bin/smurg`: their `SKILL.md` names the full path of this smurg instead. Both agents copy a
//! plugin when they install it, so `smurg setup` installs it again after an update.

use crate::{Daemon, StatePaths};
use serde_json::{Value, json};
use smurg_proto::local::HookEvent;
use smurg_proto::types::AgentKind;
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
///
/// On Windows the script is read by the POSIX shell Claude Code runs there (Git Bash), which takes a
/// path with `/` for the same file; a `\\` is written as `/` so that no shell reads it as an escape.
pub fn bin_script(smurg_exe: &str) -> String {
    let exe = if cfg!(windows) {
        smurg_exe.replace('\\', "/")
    } else {
        smurg_exe.to_string()
    };
    format!("#!/bin/sh\nexec '{}' \"$@\"\n", exe.replace('\'', "'\\''"))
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
        "description": DESCRIPTION,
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
    if mode == FILE_MODE {
        return Ok(());
    }
    crate::os::set_mode(path, mode)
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
            "description": DESCRIPTION,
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

/// Writes the plugin directories (at every start, so the hooks name the running executable): Claude
/// Code's two, and the ones for Codex and Antigravity (section 7b).
pub(crate) async fn write_plugin(d: &Daemon) -> std::io::Result<()> {
    let exe = d.config().smurg_exe.to_string_lossy().into_owned();
    let stub = d.config().skill_stub.clone();
    for (path, bytes, mode) in plugin_files(&d.paths().plugin(), &exe, &stub) {
        d.persist.write_now(path.clone(), bytes).await?;
        set_mode(&path, mode)?;
    }
    let paths = d.paths().clone();
    tokio::task::spawn_blocking(move || {
        write_marketplace(&paths, &exe, &stub)?;
        write_codex_marketplace(&paths, &exe, &stub)?;
        write_agy_plugin(&paths, &exe, &stub)
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
}

// ---------------------------------------------------------------------------------------------------
// Codex and Antigravity (section 7b)

/// What the plugin says it is, in every manifest.
const DESCRIPTION: &str = "Talk to other agents and give them tasks through smurg, across computers.";

/// `s` quoted for a POSIX shell: in single quotes, a `'` written as `'\''`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The command line of one hook of Codex or Antigravity: unlike Claude Code's hooks file, theirs has
/// one shell command line, `<smurg, quoted> hook <event> --agent <agent>`. With `home` (a state
/// folder that is not the usual one, [`other_home`]) it starts with `env SMURG_HOME=<home, quoted>`:
/// a hook does not always run in the environment its agent was started in (Codex's shared
/// background server runs the hooks of every Codex), and it must reach the daemon that installed it.
///
/// On Windows the line may be read by Git Bash, by `cmd.exe` or by PowerShell, which agree on little
/// ([`windows_word`]).
pub fn hook_command(smurg_exe: &str, event: &str, agent: AgentKind, home: Option<&str>) -> String {
    hook_command_for(cfg!(windows), smurg_exe, event, agent, home)
}

/// [`hook_command`] for Windows (`windows`) or for a POSIX system.
fn hook_command_for(
    windows: bool,
    smurg_exe: &str,
    event: &str,
    agent: AgentKind,
    home: Option<&str>,
) -> String {
    let word = |s: &str| if windows { windows_word(s) } else { sh_quote(s) };
    let home = home
        .map(|h| format!("env SMURG_HOME={} ", word(h)))
        .unwrap_or_default();
    format!(
        "{home}{} hook {event} --agent {}",
        word(smurg_exe),
        agent.as_str()
    )
}

/// A path as one word of a command line that Git Bash, `cmd.exe` and PowerShell all read as that
/// path, as far as one spelling can: every `\\` becomes `/` (all three find the file, and no shell
/// reads an escape), and a path of letters, digits and `. _ / : ~ + -` only stands bare. Any other
/// path (a space in the user's name) is put in double quotes, which Git Bash and `cmd.exe` read as one
/// word and PowerShell does not accept at the start of a line; a path with a character that still
/// means something inside double quotes is put in single quotes, for Git Bash alone.
pub fn windows_word(path: &str) -> String {
    let path = path.replace('\\', "/");
    let bare = |c: char| c.is_ascii_alphanumeric() || "._/:~+-".contains(c);
    if !path.is_empty() && path.chars().all(bare) {
        path
    } else if path.chars().any(|c| "\"$`%!^".contains(c)) {
        sh_quote(&path)
    } else {
        format!("\"{path}\"")
    }
}

/// The state folder as a hook's command names it ([`hook_command`]): `None` for the usual one
/// (`~/.smurg/node`), which a hook finds by itself.
pub fn other_home(paths: &StatePaths) -> Option<String> {
    let usual = crate::util::home_dir().map(|h| h.join(".smurg").join("node"));
    (usual.as_deref() != Some(paths.root.as_path())).then(|| paths.root.to_string_lossy().into_owned())
}

/// The time cap of a Codex or Antigravity hook of `event`, in seconds: `SessionStart` may start the
/// daemon and register the session, so it has more. Codex gives `SessionEnd` at most 3 s and warns
/// about a file that asks for more.
fn agent_hook_timeout(event: &str, agent: AgentKind) -> u64 {
    match (event, agent) {
        ("SessionStart", _) => 20,
        ("SessionEnd", AgentKind::Codex) => 3,
        _ => HOOK_TIMEOUT_SECS,
    }
}

/// One handler of a Codex or Antigravity hooks file.
fn agent_handler(smurg_exe: &str, event: &str, agent: AgentKind, home: Option<&str>) -> Value {
    json!({
        "type": "command",
        "command": hook_command(smurg_exe, event, agent, home),
        "timeout": agent_hook_timeout(event, agent),
    })
}

/// The events of Codex's hooks that smurg uses (the same names as Claude Code's).
pub const CODEX_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "SessionEnd",
];

/// The events of Antigravity's hooks that smurg uses.
pub const AGY_EVENTS: [&str; 5] = [
    "SessionStart",
    "PreInvocation",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];

/// The name of the group in Antigravity's hooks file.
const AGY_GROUP: &str = "smurg";

/// Codex's `hooks/hooks.json`: `{"hooks": {"<Event>": [{"hooks": [handler]}]}}`.
pub fn codex_hooks_json(smurg_exe: &str, home: Option<&str>) -> Value {
    let mut hooks = serde_json::Map::new();
    for ev in CODEX_EVENTS {
        hooks.insert(
            ev.to_string(),
            json!([{ "hooks": [agent_handler(smurg_exe, ev, AgentKind::Codex, home)] }]),
        );
    }
    json!({ "hooks": Value::Object(hooks) })
}

/// Antigravity's `hooks.json` (at the plugin's root): `{"smurg": {"<Event>": [handler]}}`, and for the
/// tool events `[{"matcher": "*", "hooks": [handler]}]`.
pub fn agy_hooks_json(smurg_exe: &str, home: Option<&str>) -> Value {
    let mut group = serde_json::Map::new();
    for ev in AGY_EVENTS {
        let h = agent_handler(smurg_exe, ev, AgentKind::Antigravity, home);
        let list = if matches!(ev, "PreToolUse" | "PostToolUse") {
            json!([{ "matcher": "*", "hooks": [h] }])
        } else {
            json!([h])
        };
        group.insert(ev.to_string(), list);
    }
    let mut root = serde_json::Map::new();
    root.insert(AGY_GROUP.to_string(), Value::Object(group));
    Value::Object(root)
}

/// `smurg` as a shell word: the path itself when it holds no character a shell treats as syntax,
/// else quoted.
fn sh_word(s: &str) -> String {
    if cfg!(windows) {
        return windows_word(s);
    }
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/+-@".contains(c))
    {
        s.to_string()
    } else {
        sh_quote(s)
    }
}

/// The `SKILL.md` of the Codex and Antigravity plugins: the stub with, right after its front matter,
/// one line that gives the full path of this smurg. Neither plugin puts `smurg` on the agent's
/// `PATH` (Claude Code's `bin/smurg`), so an agent whose `PATH` lacks it runs that path.
pub fn agent_skill(skill_stub: &str, smurg_exe: &str) -> String {
    let line = format!(
        "This computer's smurg is `{}`: where the command `smurg` is not found, run that full path in its place.\n",
        sh_word(smurg_exe)
    );
    // The front matter is `---` … `---` at the start; without one the line goes first.
    if let Some(rest) = skill_stub.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---\n")
    {
        let cut = 4 + end + 5;
        let (head, body) = skill_stub.split_at(cut);
        return format!("{head}\n{line}{body}");
    }
    format!("{line}\n{skill_stub}")
}

/// The files of the Codex marketplace in `market` (`codex-marketplace/`).
fn codex_files(market: &Path, smurg_exe: &str, skill_stub: &str, home: Option<&str>) -> Vec<PluginFile> {
    let marketplace = json!({
        "name": MARKETPLACE_NAME,
        "plugins": [{
            "name": "smurg",
            "source": { "source": "local", "path": "./plugins/smurg" },
            "policy": { "installation": "AVAILABLE", "authentication": "ON_INSTALL" },
            "category": "Productivity",
        }],
    });
    let manifest = json!({
        "name": "smurg",
        "version": env!("CARGO_PKG_VERSION"),
        "description": DESCRIPTION,
        "author": { "name": "smurg" },
        "skills": "./skills/",
        "interface": {
            "displayName": "smurg",
            "shortDescription": "Mail and tasks between coding agents, across computers",
            "longDescription": "smurg lets this agent send mail to other coding agents (Claude Code, Codex, Antigravity), yours and your teammates', on this computer or on another, give them tasks, and be woken when mail arrives.",
            "developerName": "smurg",
            "category": "Productivity",
            "capabilities": [],
        },
    });
    let plugin = market.join("plugins/smurg");
    vec![
        (
            market.join(".agents/plugins/marketplace.json"),
            pretty(&marketplace),
            FILE_MODE,
        ),
        (
            plugin.join(".codex-plugin/plugin.json"),
            pretty(&manifest),
            FILE_MODE,
        ),
        (
            plugin.join("hooks/hooks.json"),
            pretty(&codex_hooks_json(smurg_exe, home)),
            FILE_MODE,
        ),
        (
            plugin.join("skills/smurg/SKILL.md"),
            agent_skill(skill_stub, smurg_exe).into_bytes(),
            FILE_MODE,
        ),
    ]
}

/// The files of the Antigravity plugin in `dir` (`agy-plugin/`).
fn agy_files(dir: &Path, smurg_exe: &str, skill_stub: &str, home: Option<&str>) -> Vec<PluginFile> {
    let manifest = json!({
        "name": "smurg",
        "version": env!("CARGO_PKG_VERSION"),
        "description": DESCRIPTION,
    });
    vec![
        (dir.join("plugin.json"), pretty(&manifest), FILE_MODE),
        (
            dir.join("hooks.json"),
            pretty(&agy_hooks_json(smurg_exe, home)),
            FILE_MODE,
        ),
        (
            dir.join("skills/smurg/SKILL.md"),
            agent_skill(skill_stub, smurg_exe).into_bytes(),
            FILE_MODE,
        ),
    ]
}

fn write_files(files: Vec<PluginFile>) -> std::io::Result<()> {
    for (path, bytes, mode) in files {
        crate::util::write_atomic(&path, &bytes)?;
        set_mode(&path, mode)?;
    }
    Ok(())
}

/// Writes `codex-marketplace/` for Codex (`codex plugin marketplace add` takes it; Codex copies the
/// plugin when it installs it).
pub fn write_codex_marketplace(paths: &StatePaths, smurg_exe: &str, skill_stub: &str) -> std::io::Result<()> {
    write_files(codex_files(
        &paths.codex_marketplace(),
        smurg_exe,
        skill_stub,
        other_home(paths).as_deref(),
    ))
}

/// Writes `agy-plugin/` for Antigravity (`agy plugin install` takes it and copies it).
pub fn write_agy_plugin(paths: &StatePaths, smurg_exe: &str, skill_stub: &str) -> std::io::Result<()> {
    write_files(agy_files(
        &paths.agy_plugin(),
        smurg_exe,
        skill_stub,
        other_home(paths).as_deref(),
    ))
}

/// Writes the folder an agent's install command takes ([`StatePaths::agent_install_dir`]).
pub fn write_for(
    paths: &StatePaths,
    agent: AgentKind,
    smurg_exe: &str,
    skill_stub: &str,
) -> std::io::Result<()> {
    match agent {
        AgentKind::Claude => write_marketplace(paths, smurg_exe, skill_stub),
        AgentKind::Codex => write_codex_marketplace(paths, smurg_exe, skill_stub),
        AgentKind::Antigravity => write_agy_plugin(paths, smurg_exe, skill_stub),
    }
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

    /// `path` as the command line of a hook names it on this system.
    fn word(path: &str) -> String {
        if cfg!(windows) {
            windows_word(path)
        } else {
            sh_quote(path)
        }
    }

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

    /// Section 7b: Codex's hooks file has exactly this shape: one group per event, no matcher, one
    /// command line each, 20 s for `SessionStart` and 5 s for the others.
    #[test]
    fn codex_hooks_have_codex_shape() {
        let v = codex_hooks_json("/opt/smurg/bin/smurg", None);
        let mut want = serde_json::Map::new();
        for ev in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "PermissionRequest",
            "Stop",
            "SessionEnd",
        ] {
            let timeout = match ev {
                "SessionStart" => 20,
                "SessionEnd" => 3,
                _ => 5,
            };
            want.insert(
                ev.to_string(),
                json!([{ "hooks": [{
                    "type": "command",
                    "command": format!("{} hook {ev} --agent codex", word("/opt/smurg/bin/smurg")),
                    "timeout": timeout,
                }] }]),
            );
        }
        assert_eq!(v, json!({ "hooks": Value::Object(want) }));
    }

    /// Section 7b: Antigravity's hooks file: one group `smurg`, a list of handlers per event, and
    /// `matcher: "*"` groups for the tool events.
    #[test]
    fn agy_hooks_have_antigravity_shape() {
        let v = agy_hooks_json("/opt/smurg", None);
        let h = |ev: &str| {
            json!({
                "type": "command",
                "command": format!("{} hook {ev} --agent antigravity", word("/opt/smurg")),
                "timeout": if ev == "SessionStart" { 20 } else { 5 },
            })
        };
        assert_eq!(
            v,
            json!({ "smurg": {
                "SessionStart": [h("SessionStart")],
                "PreInvocation": [h("PreInvocation")],
                "Stop": [h("Stop")],
                "PreToolUse": [{ "matcher": "*", "hooks": [h("PreToolUse")] }],
                "PostToolUse": [{ "matcher": "*", "hooks": [h("PostToolUse")] }],
            } })
        );
    }

    /// The command line of a hook survives a path with a space and a single quote: a POSIX shell
    /// runs that very file with the hook's arguments.
    #[cfg(unix)]
    #[test]
    fn a_hook_command_line_survives_any_path() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("it's a $dir `x`");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("smurg");
        std::fs::write(&exe, "#!/bin/sh\nprintf '%s|' \"$0\" \"$@\"\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe = exe.to_string_lossy().into_owned();
        // The same with a state folder of its own: the hook gets it as `SMURG_HOME`.
        let state = dir.join("state 'x'").to_string_lossy().into_owned();
        let with_home = hook_command(&exe, "Stop", AgentKind::Codex, Some(&state));
        let script = "#!/bin/sh\nprintf '%s|' \"$SMURG_HOME\" \"$@\"\n";
        std::fs::write(dir.join("smurg"), script).unwrap();
        let o = std::process::Command::new("sh")
            .args(["-c", &with_home])
            .env_remove("SMURG_HOME")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            format!("{state}|hook|Stop|--agent|codex|"),
            "{with_home}"
        );
        std::fs::write(dir.join("smurg"), "#!/bin/sh\nprintf '%s|' \"$0\" \"$@\"\n").unwrap();
        let home = None;
        for (hooks, agent) in [
            (
                codex_hooks_json(&exe, home)["hooks"]["Stop"][0]["hooks"][0].clone(),
                "codex",
            ),
            (
                agy_hooks_json(&exe, home)["smurg"]["PreToolUse"][0]["hooks"][0].clone(),
                "antigravity",
            ),
        ] {
            let line = hooks["command"].as_str().unwrap();
            let o = std::process::Command::new("sh")
                .args(["-c", line])
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{line}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            let ev = if agent == "codex" { "Stop" } else { "PreToolUse" };
            assert_eq!(
                String::from_utf8_lossy(&o.stdout),
                format!("{exe}|hook|{ev}|--agent|{agent}|")
            );
        }
        assert_eq!(sh_quote("/a'b c"), "'/a'\\''b c'");
        // Windows: one spelling for three shells, as far as there is one.
        assert_eq!(
            windows_word("C:\\Users\\ada\\.local\\bin\\smurg.exe"),
            "C:/Users/ada/.local/bin/smurg.exe"
        );
        assert_eq!(
            windows_word("C:\\Users\\Ada L\\smurg.exe"),
            "\"C:/Users/Ada L/smurg.exe\""
        );
        assert_eq!(windows_word("C:\\a%b\\smurg.exe"), "'C:/a%b/smurg.exe'");
        assert_eq!(windows_word(""), "\"\"");
        assert_eq!(
            hook_command_for(true, "C:\\bin\\smurg.exe", "Stop", AgentKind::Codex, None),
            "C:/bin/smurg.exe hook Stop --agent codex"
        );
        assert_eq!(
            hook_command_for(false, "/bin/smurg", "Stop", AgentKind::Codex, Some("/s t")),
            "env SMURG_HOME='/s t' '/bin/smurg' hook Stop --agent codex"
        );
    }

    /// The Codex and Antigravity folders: their files, the manifests, and the skill that names this
    /// smurg's full path right after its front matter.
    #[test]
    fn the_other_agents_plugin_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = StatePaths::new(tmp.path());
        let stub = "---\nname: smurg\ndescription: >-\n  d\n---\n\n# smurg\n\nbody\n";
        // A state folder that is not the usual one: the hooks name it.
        let home = other_home(&paths);
        assert_eq!(home.as_deref(), Some(tmp.path().to_string_lossy().as_ref()));
        let home = home.as_deref();
        write_codex_marketplace(&paths, "/opt/my smurg/smurg", stub).unwrap();
        write_agy_plugin(&paths, "/opt/smurg", stub).unwrap();
        let read =
            |p: std::path::PathBuf| -> Value { serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap() };
        let market = paths.codex_marketplace();
        assert_eq!(
            read(market.join(".agents/plugins/marketplace.json")),
            json!({"name":"smurg","plugins":[{"name":"smurg","source":{"source":"local","path":"./plugins/smurg"},"policy":{"installation":"AVAILABLE","authentication":"ON_INSTALL"},"category":"Productivity"}]})
        );
        let m = read(paths.codex_plugin().join(".codex-plugin/plugin.json"));
        assert_eq!(m["name"], "smurg");
        assert_eq!(m["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(m["skills"], "./skills/");
        assert_eq!(m["author"]["name"], "smurg");
        for k in [
            "displayName",
            "shortDescription",
            "longDescription",
            "developerName",
            "category",
        ] {
            assert!(m["interface"][k].is_string(), "{k}");
        }
        assert_eq!(m["interface"]["capabilities"], json!([]));
        assert_eq!(
            read(paths.codex_plugin().join("hooks/hooks.json")),
            codex_hooks_json("/opt/my smurg/smurg", home)
        );
        let skill = std::fs::read_to_string(paths.codex_plugin().join("skills/smurg/SKILL.md")).unwrap();
        // A path with a space: single quotes for a POSIX shell, double quotes on Windows.
        let named = if cfg!(windows) {
            "\"/opt/my smurg/smurg\""
        } else {
            "'/opt/my smurg/smurg'"
        };
        assert_eq!(
            skill,
            format!(
                "---\nname: smurg\ndescription: >-\n  d\n---\n\nThis computer's smurg is `{named}`: where the command `smurg` is not found, run that full path in its place.\n\n# smurg\n\nbody\n"
            )
        );
        assert!(!paths.codex_plugin().join("bin").exists());

        let agy = paths.agy_plugin();
        let m = read(agy.join("plugin.json"));
        assert_eq!(
            m,
            json!({"name":"smurg","version":env!("CARGO_PKG_VERSION"),"description":DESCRIPTION})
        );
        assert_eq!(read(agy.join("hooks.json")), agy_hooks_json("/opt/smurg", home));
        assert_eq!(
            hook_command_for(false, "/opt/smurg", "Stop", AgentKind::Codex, Some("/s/it's")),
            "env SMURG_HOME='/s/it'\\''s' '/opt/smurg' hook Stop --agent codex"
        );
        assert!(!agy.join("hooks/hooks.json").exists());
        let skill = std::fs::read_to_string(agy.join("skills/smurg/SKILL.md")).unwrap();
        assert!(
            skill.contains("\nThis computer's smurg is `/opt/smurg`: "),
            "{skill}"
        );
        assert!(skill.starts_with("---\nname: smurg\n"));
        // A stub without front matter gets the line first.
        assert!(agent_skill("# x\n", "/s").starts_with("This computer's smurg is `/s`"));
        for f in [
            agy.join("plugin.json"),
            agy.join("hooks.json"),
            paths.codex_plugin().join("hooks/hooks.json"),
        ] {
            if cfg!(unix) {
                assert_eq!(crate::os::mode_of(&f), Some(0o600), "{f:?}");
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
