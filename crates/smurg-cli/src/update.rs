//! `smurg update`: replaces this command with the newest release. It runs the installer that this
//! executable carries (`scripts/install.sh`, the one `https://smurg.ai/install.sh` serves; on Windows
//! `scripts/install.ps1`): the download comes from the GitHub release, is checked against its
//! `SHA256SUMS` and must answer `version` before it replaces the file. Then the daemon is started
//! again with the new command, unless that would end a session smurg started.
//!
//! On Windows the file of a program that runs cannot be written or deleted, but it can be renamed:
//! the installer sets the old file aside as `smurg.exe.<id>.old` and removes it at the next install.

use crate::client::{self, CliError, Client};
use crate::uninstall;
use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::local::*;
use smurg_proto::types::SessionStatus;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// The installer, as released with this executable.
#[cfg(not(windows))]
const INSTALLER: &str = include_str!("../../../scripts/install.sh");
/// The installer of Windows. It is read by PowerShell from its input, in the console's code page:
/// the file holds plain ASCII only (a test says so).
#[cfg(any(windows, test))]
const INSTALLER_WINDOWS: &str = include_str!("../../../scripts/install.ps1");

/// The command that reads the installer from its input and runs it.
#[cfg(not(windows))]
fn installer_command() -> (Command, &'static str) {
    let mut sh = Command::new("sh");
    sh.arg("-s");
    (sh, INSTALLER)
}

/// The command that reads the installer from its input and runs it: Windows PowerShell. The text is run as a script block, not as
/// a file, so the computer's rule for script files (the execution policy) does not stop smurg's own
/// script, and nothing is written to disk to be run.
#[cfg(windows)]
fn installer_command() -> (Command, &'static str) {
    let mut shell = smurg_daemon::os::powershell();
    shell.args(["-Command", "& ([ScriptBlock]::Create([Console]::In.ReadToEnd()))"]);
    (shell, INSTALLER_WINDOWS)
}

/// What was done.
#[derive(Serialize)]
struct Report {
    /// The version that ran this command.
    from: &'static str,
    /// The version installed, or (with `--check`) available; absent when this one is the newest.
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// The newest release's version, whenever the installer said it (also when it is this one).
    #[serde(skip_serializing_if = "Option::is_none")]
    newest: Option<String>,
    /// True when the command's file was replaced.
    updated: bool,
    /// The command's file.
    command: PathBuf,
    /// `restarted`, `not_running`, `left` (see `daemon_note`) or, when nothing was installed,
    /// `unchanged`.
    daemon: &'static str,
    /// Why the daemon still runs the older version, and what to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    daemon_note: Option<String>,
}

/// The daemon as it was before the update.
struct Daemon {
    /// Its pid; `None` for an older smurg's that does not tell.
    pid: Option<u32>,
    /// The sessions smurg started that still run; `None` when the daemon did not tell.
    started: Option<usize>,
}

/// The running daemon, after the standing check of the people commands.
fn daemon() -> Result<Option<Daemon>, CliError> {
    let asked = Client::connect().and_then(|mut c| {
        c.require_owner_standing("update")?;
        let st = match c.call(StatusParams {}) {
            Ok(st) => st,
            // A daemon of an older smurg cannot judge the standing and tells nothing.
            Err(e) if c.refused_by_older(&e)? => {
                return Ok(Daemon {
                    pid: None,
                    started: None,
                });
            }
            Err(e) => return Err(e),
        };
        let mut started = Some(0);
        for w in &st.workspaces {
            match c.call(SessionListParams {
                workspace: Some(w.id),
                machine: None,
            }) {
                Ok(r) => {
                    let n = r
                        .sessions
                        .iter()
                        .filter(|s| !s.external && s.status != SessionStatus::Exited)
                        .count();
                    started = started.map(|k| k + n);
                }
                Err(_) => started = None,
            }
        }
        Ok(Daemon {
            pid: Some(st.pid),
            started,
        })
    });
    match asked {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.code == ErrorCode::DaemonNotRunning => Ok(None),
        Err(e) => Err(e),
    }
}

/// The newest release's version in a line of the installer: "Up to date: smurg <this> (the newest
/// release is <v>)", "Available: smurg <v> (this is <this>). …" or "Installed: <file> (smurg <v>
/// (protocol N))".
fn newest_in(line: &str) -> Option<String> {
    let word = |rest: &str| {
        rest.split([' ', ')'])
            .next()
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    if let Some(rest) = line.strip_prefix("Installed: ") {
        rest.split("(smurg ").nth(1).and_then(word)
    } else if let Some(rest) = line.strip_prefix("Available: smurg ") {
        word(rest)
    } else if line.starts_with("Up to date: ") {
        line.split("(the newest release is ").nth(1).and_then(word)
    } else {
        None
    }
}

/// `smurg update [--check]`. `--check` replaces nothing, so it also answers for a command that
/// `smurg update` would not replace (one inside the desktop app that ended with 0.10.0, which asked it
/// this way).
pub fn run(check: bool, json: bool) -> Result<(), CliError> {
    let from = env!("CARGO_PKG_VERSION");
    // Only an update may restart the daemon; a check does not ask it anything.
    let before = if check { None } else { daemon()? };
    let exe = std::env::current_exe()?;
    let kept = uninstall::command_kept_because(&exe);
    if let (Some(why), false) = (&kept, check) {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            format!(
                "`smurg update` replaces a `smurg` file that the installer put there, and {} is not one ({why}). Get the newest version from https://smurg.ai",
                exe.display()
            ),
        ));
    }
    let dir = exe
        .parent()
        .ok_or_else(|| CliError::new(ErrorCode::Internal, "the command's folder could not be found"))?;

    // The installer, read from this executable (nothing is downloaded and run as a script).
    let (mut sh, installer) = installer_command();
    sh.env("SMURG_INSTALL_DIR", dir)
        .env("SMURG_UPDATE", from)
        .env_remove("SMURG_VERSION")
        .env_remove("SMURG_UPDATE_CHECK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if check {
        sh.env("SMURG_UPDATE_CHECK", "1");
    }
    let mut child = sh.spawn().map_err(|e| {
        CliError::new(
            ErrorCode::Internal,
            format!("{} could not be run: {e}", sh.get_program().to_string_lossy()),
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A script that stops early may close its input before all of it is written.
        let _ = stdin.write_all(installer.as_bytes());
    }
    let mut to = None;
    let mut newest = None;
    let mut updated = false;
    if let Some(out) = child.stdout.take() {
        // Read as bytes: a line that is not UTF-8 (a folder's name in another code page) must not end
        // the reading.
        let mut out = BufReader::new(out);
        let mut bytes = Vec::new();
        while out.read_until(b'\n', &mut bytes).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let line = text.trim_end_matches(['\r', '\n']).to_string();
            bytes.clear();
            if let Some(v) = newest_in(&line) {
                if line.starts_with("Installed: ") {
                    updated = true;
                }
                if !line.starts_with("Up to date: ") {
                    to = Some(v.clone());
                }
                newest = Some(v);
            }
            if json {
                continue;
            }
            // This command is not one `smurg update` replaces: the hint at the end would be wrong.
            match (&kept, line.strip_suffix(" To install it: smurg update")) {
                (Some(_), Some(available)) => {
                    say!("{available} Get the newest version from https://smurg.ai");
                }
                _ => say!("{line}"),
            }
        }
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(CliError::new(
            ErrorCode::Unavailable,
            if check {
                "the check did not finish (the line above says why)"
            } else {
                "the update did not finish (the line above says why); the command was not replaced"
            },
        ));
    }

    // The daemon still runs the file it was started from. Start it again with the new one when that
    // ends nothing: it was started in the background and no session smurg started runs.
    let paths = smurg_daemon::StatePaths::new(client::daemon_state_dir()?);
    let (daemon, daemon_note) = match (&before, updated) {
        (_, false) => ("unchanged", None),
        (None, true) => ("not_running", None),
        (Some(d), true) => {
            let again = format!("`{} daemon --background`", exe.display());
            let why = if !paths.daemon_started().exists() {
                Some(
                    "it runs in a terminal of its own: stop it there (Ctrl-C) and start it again".to_string(),
                )
            } else {
                match d.started {
                    Some(0) => None,
                    Some(n) => Some(format!(
                        "{n} session(s) that smurg started would end. When they may end: `smurg stop`, then {again}"
                    )),
                    None => Some(format!(
                        "it did not say which sessions it runs. When they may end: `smurg stop`, then {again}"
                    )),
                }
            };
            match why {
                Some(why) => ("left", Some(why)),
                None => {
                    uninstall::stop_daemon(
                        &paths.socket(),
                        d.pid,
                        &format!("The command is updated; start the daemon with {again}"),
                    )?;
                    // The new file, by its path: this process still is the old one.
                    let started = Command::new(&exe)
                        .args(["daemon", "--background"])
                        .stdin(Stdio::null())
                        .output();
                    let ok = started.as_ref().is_ok_and(|o| o.status.success());
                    let lines: Vec<String> = match &started {
                        Ok(o) => String::from_utf8_lossy(&o.stderr)
                            .lines()
                            .map(str::to_string)
                            .collect(),
                        Err(e) => vec![e.to_string()],
                    };
                    if ok {
                        ("restarted", None)
                    } else {
                        (
                            "left",
                            Some(format!(
                                "it was stopped and did not start again ({}). Start it: {again}",
                                lines.join(" ")
                            )),
                        )
                    }
                }
            }
        }
    };

    if json {
        return crate::print_json(&Report {
            from,
            to,
            newest,
            updated,
            command: exe,
            daemon,
            daemon_note,
        });
    }
    if !updated {
        return Ok(());
    }
    match (daemon, &daemon_note) {
        ("restarted", _) => {
            say!("The daemon was started again with the new command. An agent you started yourself joins");
            say!("again by itself at its next prompt.");
        }
        ("left", Some(why)) => {
            say!("The daemon still runs smurg {from}: {why}");
        }
        _ => {}
    }
    // The plugin's markers name the version that installed them; `smurg setup` renews them (Codex
    // and Antigravity hold a copy of the old plugin until then).
    let stale = smurg_proto::types::AgentKind::ALL.into_iter().any(|a| {
        std::fs::read_to_string(crate::setup::marker(&paths, a))
            .is_ok_and(|t| t.lines().next() != to.as_deref())
    });
    if stale {
        say!(
            "Next: {} setup   (it renews the plugin in your agents and says what is left)",
            exe.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{INSTALLER_WINDOWS, newest_in};

    /// PowerShell reads the installer from its input in the console's code page, and `smurg update`
    /// reads the lines it prints: the same three as `install.sh` prints.
    #[test]
    fn the_installer_of_windows_is_plain_and_says_what_is_read_here() {
        assert!(INSTALLER_WINDOWS.is_ascii());
        for line in [
            r#"Say "Up to date: smurg $update (the newest release is $version)""#,
            r#"Say "Available: smurg $version (this is $update). To install it: smurg update""#,
            r#"Say "Installed: $exe ($said)""#,
        ] {
            assert!(INSTALLER_WINDOWS.contains(line), "{line}");
        }
        let unix = include_str!("../../../scripts/install.sh");
        for line in [
            r#"say "Up to date: smurg $update (the newest release is $version)""#,
            r#"say "Available: smurg $version (this is $update). To install it: smurg update""#,
            r#"say "Installed: $dir/smurg ($line)""#,
        ] {
            assert!(unix.contains(line), "{line}");
        }
    }

    #[test]
    fn the_newest_version_in_each_line_of_the_installer() {
        let cases = [
            (
                "Up to date: smurg 0.8.5 (the newest release is 0.8.5)",
                Some("0.8.5"),
            ),
            (
                "Up to date: smurg 0.8.5 (the newest release is 0.8.0)",
                Some("0.8.0"),
            ),
            (
                "Available: smurg 0.8.6 (this is 0.8.5). To install it: smurg update",
                Some("0.8.6"),
            ),
            (
                "Installed: /home/x/.local/bin/smurg (smurg 0.8.6 (protocol 8))",
                Some("0.8.6"),
            ),
            ("Downloading smurg-0.8.6-linux-x64.tar.gz", None),
            ("Up to date: smurg 0.8.5", None),
            ("", None),
        ];
        for (line, want) in cases {
            assert_eq!(newest_in(line).as_deref(), want, "{line}");
        }
    }
}
