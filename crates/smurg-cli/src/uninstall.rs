//! `smurg uninstall`: takes smurg off this computer. Without `--yes` it only says what it would do
//! (the CLI never asks a question). With `--yes` it stops the daemon, removes the plugin from each
//! agent (Claude Code, Codex, Antigravity) whose command is found, deletes the state folder and
//! deletes the command itself, in that order: when the daemon cannot be stopped, nothing is removed.
//!
//! On Windows the file of a program that runs cannot be deleted, this command's own least of all. It
//! is renamed (so that `smurg` is no command any more at once) and a small PowerShell that outlives
//! this command deletes the renamed file a moment later ([`remove_own_file`]).

use crate::client::{self, CliError, Client};
use crate::setup;
use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::local::*;
use smurg_proto::types::AgentKind;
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
    /// Claude Code's plugin: `removed`, `not_installed`, `claude_not_found`, or (without `--yes`)
    /// `to_remove`.
    plugin: &'static str,
    /// Each agent's plugin (section 7b).
    agents: Vec<AgentPlugin>,
    /// The state folder.
    state_dir: PathBuf,
    /// `removed`, `absent`, `not_smurgs` (left: it does not look like a state folder), or (without
    /// `--yes`) `to_remove`.
    state: &'static str,
    /// The command's file.
    command: PathBuf,
    /// `removed`, `removing` (Windows: it is no command any more, and its file is deleted a moment
    /// after this command ended), `kept` (`--keep-command`), `left` (see `command_note`), or (without
    /// `--yes`) `to_remove`.
    command_state: &'static str,
    /// Why the command's file was left.
    #[serde(skip_serializing_if = "Option::is_none")]
    command_note: Option<String>,
}

/// What happens to the plugin of one agent.
#[derive(Serialize)]
struct AgentPlugin {
    /// `claude`, `codex` or `antigravity`.
    agent: AgentKind,
    /// `removed`, `not_installed`, `not_found` (its command is not found), or (without `--yes`)
    /// `to_remove`.
    plugin: &'static str,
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
    let real = smurg_daemon::os::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let text = real.to_string_lossy();
    if text.contains(".app/Contents/") {
        return Some("it is part of the smurg app: move the app to the Trash".into());
    }
    // Inside a mounted AppImage (`APPDIR`); the variable alone says nothing, a program started from
    // an AppImage hands it to every child.
    if std::env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .and_then(|d| smurg_daemon::os::canonicalize(d).ok())
        .is_some_and(|d| real.starts_with(d))
    {
        return Some("it runs from an AppImage: delete the AppImage file".into());
    }
    if !is_named_smurg(&real, cfg!(windows)) {
        return Some("the file is not named smurg: delete it yourself".into());
    }
    None
}

/// True when `file` has the name the installer gives the command: `smurg`, on Windows `smurg.exe` in
/// any letter case.
fn is_named_smurg(file: &Path, windows: bool) -> bool {
    file.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        if windows {
            n.eq_ignore_ascii_case("smurg.exe")
        } else {
            n == "smurg"
        }
    })
}

/// Deletes the file of this command. `Ok(true)`: it is gone. `Ok(false)` (Windows): it is renamed
/// and is deleted a moment after this command ended.
#[cfg(not(windows))]
fn remove_own_file(exe: &Path) -> std::io::Result<bool> {
    // A running program's file can be deleted.
    std::fs::remove_file(exe).map(|()| true)
}

/// Deletes the file of this command. `Ok(true)`: it is gone. `Ok(false)`: it is renamed
/// and is deleted a moment after this command ended.
///
/// Windows deletes no file of a program that runs, but renames it. The file gets the name the
/// installer gives a file it sets aside (`smurg.exe.<id>.old`), so `smurg` is no command any more
/// when this returns; a PowerShell without a window then waits for this process to end and deletes
/// every such file of the folder. It gets the folder and the process id in its environment, not on
/// its command line, where a folder's name could be read as code. When it cannot be started, the
/// renamed file stays (it is of no use to anything, and the next install removes it).
#[cfg(windows)]
fn remove_own_file(exe: &Path) -> std::io::Result<bool> {
    let Some(dir) = exe.parent() else {
        return Err(std::io::Error::other("the command's folder could not be found"));
    };
    let aside = dir.join(format!("smurg.exe.{:08x}.old", std::process::id()));
    std::fs::rename(exe, &aside)?;
    let mut shell = smurg_daemon::os::powershell();
    shell
        .args([
            "-Command",
            // At most 30 tries, one a second: the file can be deleted when this command has ended.
            "try { Wait-Process -Id $env:SMURG_ENDING -Timeout 20 -ErrorAction SilentlyContinue } catch { }; \
             for ($i = 0; $i -lt 30; $i++) { \
             Get-ChildItem -LiteralPath $env:SMURG_FOLDER -Filter 'smurg.exe.*.old' -ErrorAction SilentlyContinue | \
             Remove-Item -Force -ErrorAction SilentlyContinue; \
             if (-not (Get-ChildItem -LiteralPath $env:SMURG_FOLDER -Filter 'smurg.exe.*.old' -ErrorAction SilentlyContinue)) { break }; \
             Start-Sleep -Seconds 1 }",
        ])
        .env("SMURG_ENDING", std::process::id().to_string())
        .env("SMURG_FOLDER", dir)
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Its outcome is not known here either way: the report says "in a moment".
    let _ = smurg_daemon::os::spawn_background(&mut shell);
    Ok(false)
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
        let open = smurg_daemon::local::answers(socket);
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
    let plugin_name = setup::plugin_name(AgentKind::Claude);
    // The agents whose command is found, and those that are not but have smurg's marker (installed
    // by an earlier smurg): the report names those so the person can remove the plugin there.
    let found: Vec<(AgentKind, bool)> = AgentKind::ALL
        .into_iter()
        .map(|a| (a, setup::find_command(&setup::agent_command(a)).is_some()))
        .collect();
    let marked: Vec<AgentKind> = AgentKind::ALL
        .into_iter()
        .filter(|a| setup::marker(&paths, *a).exists())
        .collect();

    if !yes {
        let report = Report {
            done: false,
            daemon: if running { "running" } else { "not_running" },
            plugin: "to_remove",
            agents: found
                .iter()
                .map(|(a, f)| AgentPlugin {
                    agent: *a,
                    plugin: if *f || *a == AgentKind::Claude {
                        "to_remove"
                    } else {
                        "not_found"
                    },
                })
                .collect(),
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
        for (a, f) in &found {
            if *f && *a != AgentKind::Claude {
                say!(
                    "  remove the smurg plugin from {} ({} {})",
                    a.label(),
                    a.command(),
                    setup::uninstall_commands(*a)[0].join(" ")
                );
            }
        }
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

    // 2. The plugin in each agent, while Claude Code's marketplace folder is still there. A missing
    //    command does not stop the removal: the rest says what is left to do.
    let mut agent_lines: Vec<(AgentKind, String)> = Vec::new();
    let mut agents: Vec<AgentPlugin> = Vec::new();
    for a in AgentKind::ALL {
        let command = setup::agent_command(a);
        let mut any = None;
        for args in setup::uninstall_commands(a) {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let Ok((ok, lines)) = setup::run_agent(a, &command, &args) else {
                break;
            };
            agent_lines.extend(lines.into_iter().map(|l| (a, l)));
            any = Some(any.unwrap_or(false) || ok);
        }
        agents.push(AgentPlugin {
            agent: a,
            plugin: match any {
                None if a == AgentKind::Claude => "claude_not_found",
                None => "not_found",
                Some(true) => "removed",
                Some(false) => "not_installed",
            },
        });
    }
    let plugin = agents
        .iter()
        .find(|p| p.agent == AgentKind::Claude)
        .map_or("claude_not_found", |p| p.plugin);
    for p in &mut agents {
        if p.plugin == "claude_not_found" {
            p.plugin = "not_found";
        }
    }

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

    // 4. The command itself, last.
    let (command_state, command_note) = if keep_command {
        ("kept", None)
    } else if let Some(why) = command_note {
        ("left", Some(why))
    } else {
        match remove_own_file(&exe) {
            Ok(true) => ("removed", None),
            Ok(false) => ("removing", None),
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
        agents,
        state_dir: root.clone(),
        state,
        command: exe.clone(),
        command_state,
        command_note,
    };
    if json {
        return crate::print_json(&report);
    }
    for (a, line) in &agent_lines {
        say!("  {}: {line}", a.command());
    }
    say!("smurg is uninstalled from this computer:");
    if stopped {
        say!("  the daemon is stopped (its sessions ended)");
    } else {
        say!("  no daemon ran");
    }
    for p in &report.agents {
        let a = p.agent;
        let name = setup::plugin_name(a);
        match p.plugin {
            "removed" => say!("  the plugin {name} is removed from {}", a.label()),
            "not_installed" => say!("  {} had no plugin {name}", a.label()),
            // Claude Code is always named; another agent only when smurg had installed it there.
            _ if a == AgentKind::Claude || marked.contains(&a) => {
                say!(
                    "  {} ({}) was not found, so its plugin list was not changed. If the smurg",
                    a.label(),
                    setup::agent_command(a)
                );
                say!("  plugin is installed there, remove it:");
                for args in setup::uninstall_commands(a) {
                    say!("    {} {}", a.command(), args.join(" "));
                }
            }
            _ => {}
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
        ("removing", _) => say!(
            "  the command {} is deleted (Windows removes its file a moment after this command ended)",
            exe.display()
        ),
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
    let others: Vec<&str> = report
        .agents
        .iter()
        .filter(|p| p.agent != AgentKind::Claude && p.plugin == "removed")
        .map(|p| p.agent.label())
        .collect();
    if !others.is_empty() {
        say!(
            "A {} that is open keeps smurg's hooks until it starts again.",
            others.join(" or ")
        );
    }
    Ok(())
}

/// What `smurg uninstall` never touches.
fn left_untouched() {
    if cfg!(windows) {
        say!(
            "It does not touch: your project folders and their git worktrees, the PATH of your account (other"
        );
        say!("programs may be in the same folder),");
    } else {
        say!(
            "It does not touch: your project folders and their git worktrees, a PATH line in your shell's profile,"
        );
    }
    say!(
        "and what the relay knows (your account, your workspaces and this computer's entry in them: another"
    );
    say!("member's `smurg machine remove` takes the computer out).");
}

#[cfg(test)]
mod tests {
    use super::is_named_smurg;
    use std::path::Path;

    #[test]
    fn the_name_the_installer_gives_the_command() {
        assert!(is_named_smurg(Path::new("/home/ada/.local/bin/smurg"), false));
        assert!(!is_named_smurg(
            Path::new("/home/ada/.local/bin/smurg-dev"),
            false
        ));
        assert!(!is_named_smurg(
            Path::new("/home/ada/.local/bin/smurg.exe"),
            false
        ));
        assert!(is_named_smurg(Path::new("smurg.exe"), true));
        assert!(is_named_smurg(Path::new("Smurg.EXE"), true));
        assert!(!is_named_smurg(Path::new("smurg"), true));
        assert!(!is_named_smurg(Path::new("smurg.exe.0000abcd.old"), true));
    }
}
