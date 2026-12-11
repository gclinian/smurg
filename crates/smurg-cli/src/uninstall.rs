//! `smurg uninstall`: takes smurg off this computer. Without `--yes` it only says what it would do
//! (the CLI never asks a question). With `--yes` it stops the daemon, removes the plugin from Claude
//! Code, deletes the state folder and deletes the command itself, in that order: when the daemon
//! cannot be stopped, nothing is removed.

use crate::client::{self, CliError, Client};
use crate::setup;
use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::local::*;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The longest wait for a stopped daemon to end.
const STOP_WAIT: Duration = Duration::from_secs(20);

/// What was done, or what would be done.
#[derive(Serialize)]
struct Report {
    /// False without `--yes`: nothing was changed.
    done: bool,
    /// `stopped`, `not_running`, or (without `--yes`) `running`.
    daemon: &'static str,
    /// `removed`, `not_installed`, `claude_not_found`, or (without `--yes`) `to_remove`.
    plugin: &'static str,
    /// The state folder.
    state_dir: PathBuf,
    /// `removed`, `absent`, `not_smurgs` (left: it does not look like a state folder), or (without
    /// `--yes`) `to_remove`.
    state: &'static str,
    /// The command's file.
    command: PathBuf,
    /// `removed`, `kept` (`--keep-command`), `left` (see `command_note`), or (without `--yes`)
    /// `to_remove`.
    command_state: &'static str,
    /// Why the command's file was left.
    #[serde(skip_serializing_if = "Option::is_none")]
    command_note: Option<String>,
}

/// The files a state folder holds: at least one of them makes a folder smurg's.
const MARKS: [&str; 6] = [
    "node.key",
    "config.json",
    "credentials.json",
    "plugin.installed",
    "marketplace",
    "run",
];

/// `absent`, `to_remove` (smurg's folder, or an empty one) or `not_smurgs`.
fn judge_state(root: &Path) -> &'static str {
    let Ok(mut entries) = std::fs::read_dir(root) else {
        return if root.symlink_metadata().is_ok() {
            "not_smurgs"
        } else {
            "absent"
        };
    };
    if MARKS.iter().any(|m| root.join(m).symlink_metadata().is_ok()) || entries.next().is_none() {
        "to_remove"
    } else {
        "not_smurgs"
    }
}

/// Why this command's file is not deleted, if it is not: it belongs to something else.
pub fn command_kept_because(exe: &Path) -> Option<String> {
    let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let text = real.to_string_lossy();
    if text.contains(".app/Contents/") {
        return Some("it is part of the smurg app: move the app to the Trash".into());
    }
    // Inside a mounted AppImage (`APPDIR`); the variable alone says nothing, a program started from
    // an AppImage hands it to every child.
    if std::env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .and_then(|d| std::fs::canonicalize(d).ok())
        .is_some_and(|d| real.starts_with(d))
    {
        return Some("it runs from an AppImage: delete the AppImage file".into());
    }
    if real.file_name().is_none_or(|n| n != "smurg") {
        return Some("the file is not named smurg: delete it yourself".into());
    }
    None
}

/// Stops the daemon and waits until it ended. `Ok(false)` when none ran. `then` ends the error of a
/// daemon that did not stop: what that means for the caller, and what to do.
pub fn stop_daemon(socket: &Path, pid: Option<u32>, then: &str) -> Result<bool, CliError> {
    match Client::connect().and_then(|mut c| c.call(StopParams {})) {
        Ok(_) => {}
        Err(e) if e.code == ErrorCode::DaemonNotRunning => return Ok(false),
        // A daemon that ends may close the connection before its answer is out: the wait below
        // finds out whether it stopped.
        Err(e) if e.code == ErrorCode::Unavailable => {}
        Err(e) => {
            return Err(CliError::new(
                e.code,
                format!("the daemon could not be stopped ({}). {then}", e.message),
            ));
        }
    }
    let until = Instant::now() + STOP_WAIT;
    loop {
        let open = UnixStream::connect(socket).is_ok();
        let alive = pid.is_some_and(setup::pid_alive);
        if !open && !alive {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Err(CliError::new(
                ErrorCode::Timeout,
                format!(
                    "the daemon{} did not end in {} s. {then}",
                    pid.map(|p| format!(" (pid {p})")).unwrap_or_default(),
                    STOP_WAIT.as_secs()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `smurg uninstall [--yes] [--keep-command]`.
pub fn run(yes: bool, keep_command: bool, json: bool) -> Result<(), CliError> {
    // The daemon's stop ends the sessions it started, this command with them: the removal would end
    // half done.
    if client::started_session().is_some() {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "`smurg uninstall` does not run in a session smurg started (stopping the daemon ends this session). Run it in a terminal of your own",
        ));
    }
    // The standing check of the people commands, as for `smurg plugin install`: a Claude Code that
    // works for another member may not take smurg off this computer.
    let status = match Client::connect().and_then(|mut c| {
        c.require_owner_standing("uninstall")?;
        match c.call(StatusParams {}) {
            Ok(st) => Ok(Some(Some(st.pid))),
            // A daemon of an older smurg cannot judge the standing; its pid stays unknown.
            Err(e) if c.refused_by_older(&e)? => Ok(Some(None)),
            Err(e) => Err(e),
        }
    }) {
        Ok(s) => s,
        Err(e) if e.code == ErrorCode::DaemonNotRunning => None,
        Err(e) => return Err(e),
    };
    let running = status.is_some();
    let pid = status.flatten();

    // Inside a registered Claude Code the state folder is the one of the daemon it belongs to.
    let paths = smurg_daemon::StatePaths::new(client::daemon_state_dir()?);
    let root = paths.root.clone();
    let exe = std::env::current_exe()?;
    let state = judge_state(&root);
    let command_note = if keep_command {
        None
    } else {
        command_kept_because(&exe)
    };
    let plugin_name = format!("smurg@{}", smurg_daemon::plugin::MARKETPLACE_NAME);

    if !yes {
        let report = Report {
            done: false,
            daemon: if running { "running" } else { "not_running" },
            plugin: "to_remove",
            state_dir: root.clone(),
            state,
            command: exe.clone(),
            command_state: if keep_command {
                "kept"
            } else if command_note.is_some() {
                "left"
            } else {
                "to_remove"
            },
            command_note: command_note.clone(),
        };
        if json {
            return crate::print_json(&report);
        }
        say!("smurg uninstall would, on this computer:");
        if running {
            say!(
                "  stop the daemon{}: every session smurg started ends",
                pid.map(|p| format!(" (pid {p})")).unwrap_or_default()
            );
        } else {
            say!("  stop no daemon (none runs)");
        }
        say!("  remove the smurg plugin from Claude Code (claude plugin uninstall {plugin_name})");
        match state {
            "to_remove" => say!(
                "  delete {}: this computer's key and login, its settings, and smurg's records of your workspaces",
                root.display()
            ),
            "absent" => say!("  delete no state folder ({} is not there)", root.display()),
            _ => say!(
                "  leave {}: it does not look like smurg's state folder",
                root.display()
            ),
        }
        match (&command_note, keep_command) {
            (_, true) => say!("  keep the command {}", exe.display()),
            (Some(why), _) => say!("  leave the command {}: {why}", exe.display()),
            (None, _) => say!("  delete the command {}", exe.display()),
        }
        left_untouched();
        say!("Nothing was changed. To do it: smurg uninstall --yes");
        return Ok(());
    }

    // 1. The daemon. When it does not stop, nothing is removed.
    let stopped = if running {
        stop_daemon(
            &paths.socket(),
            pid,
            "Nothing was removed. Run `smurg stop` in a terminal of your own, then `smurg uninstall --yes` again",
        )?
    } else {
        false
    };

    // 2. The plugin in Claude Code, while its marketplace folder is still there. A missing `claude`
    //    does not stop the removal: the rest says what is left to do.
    let claude = setup::claude_command();
    let mut claude_lines = Vec::new();
    let mut call = |args: &[&str]| -> Option<bool> {
        let (ok, lines) = setup::run_claude(&claude, args).ok()?;
        claude_lines.extend(lines);
        Some(ok)
    };
    let plugin = match call(&["plugin", "uninstall", &plugin_name]) {
        None => "claude_not_found",
        Some(a) => {
            let b = call(&[
                "plugin",
                "marketplace",
                "remove",
                smurg_daemon::plugin::MARKETPLACE_NAME,
            ]);
            if a || b == Some(true) {
                "removed"
            } else {
                "not_installed"
            }
        }
    };

    // 3. The state folder, and `~/.smurg` when nothing else is in it.
    let state = match state {
        "to_remove" => {
            let gone = match std::fs::remove_dir_all(&root) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                // A symbolic link to a folder is removed as the link it is.
                Err(_) if root.is_symlink() => std::fs::remove_file(&root),
                Err(e) => Err(e),
            };
            if let Err(e) = gone {
                return Err(CliError::new(
                    ErrorCode::Internal,
                    format!(
                        "{} could not be deleted ({e}); the command was kept. Delete the folder, or run `smurg uninstall --yes` again",
                        root.display()
                    ),
                ));
            }
            if let Some(parent) = root.parent()
                && parent.file_name().is_some_and(|n| n == ".smurg")
            {
                let _ = std::fs::remove_dir(parent);
            }
            "removed"
        }
        other => other,
    };

    // 4. The command itself, last: a running program's file can be deleted.
    let (command_state, command_note) = if keep_command {
        ("kept", None)
    } else if let Some(why) = command_note {
        ("left", Some(why))
    } else {
        match std::fs::remove_file(&exe) {
            Ok(()) => ("removed", None),
            Err(e) => (
                "left",
                Some(format!("it could not be deleted ({e}): delete it yourself")),
            ),
        }
    };

    let report = Report {
        done: true,
        daemon: if stopped { "stopped" } else { "not_running" },
        plugin,
        state_dir: root.clone(),
        state,
        command: exe.clone(),
        command_state,
        command_note,
    };
    if json {
        return crate::print_json(&report);
    }
    for line in &claude_lines {
        say!("  claude: {line}");
    }
    say!("smurg is uninstalled from this computer:");
    if stopped {
        say!("  the daemon is stopped (its sessions ended)");
    } else {
        say!("  no daemon ran");
    }
    match plugin {
        "removed" => say!("  the plugin {plugin_name} is removed from Claude Code"),
        "not_installed" => say!("  Claude Code had no plugin {plugin_name}"),
        _ => {
            say!("  Claude Code ({claude}) was not found, so its plugin list was not changed. If the smurg");
            say!("  plugin is installed there, remove it:");
            say!("    claude plugin uninstall {plugin_name}");
            say!(
                "    claude plugin marketplace remove {}",
                smurg_daemon::plugin::MARKETPLACE_NAME
            );
        }
    }
    match state {
        "removed" => say!("  {} is deleted", root.display()),
        "absent" => say!("  {} was not there", root.display()),
        _ => say!(
            "  {} was left: it does not look like smurg's state folder",
            root.display()
        ),
    }
    match (command_state, &report.command_note) {
        ("removed", _) => say!("  the command {} is deleted", exe.display()),
        ("kept", _) => say!("  the command {} is kept (--keep-command)", exe.display()),
        (_, why) => say!(
            "  the command {} was left: {}",
            exe.display(),
            why.as_deref().unwrap_or("delete it yourself")
        ),
    }
    left_untouched();
    if plugin == "removed" {
        say!(
            "A Claude Code that is open still has the plugin loaded: run /reload-plugins there, or open it anew."
        );
    }
    Ok(())
}

/// What `smurg uninstall` never touches.
fn left_untouched() {
    say!(
        "It does not touch: your project folders and their git worktrees, a PATH line in your shell's profile,"
    );
    say!(
        "and what the relay knows (your account, your workspaces and this computer's entry in them: another"
    );
    say!("member's `smurg machine remove` takes the computer out).");
}
