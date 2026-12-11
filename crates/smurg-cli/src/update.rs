//! `smurg update`: replaces this command with the newest release. It runs the installer that this
//! executable carries (`scripts/install.sh`, the one `https://smurg.ai/install.sh` serves): the
//! download comes from the GitHub release, is checked against its `SHA256SUMS` and must answer
//! `version` before it replaces the file. Then the daemon is started again with the new command,
//! unless that would end a session smurg started.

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
const INSTALLER: &str = include_str!("../../../scripts/install.sh");

/// What was done.
#[derive(Serialize)]
struct Report {
    /// The version that ran this command.
    from: &'static str,
    /// The version installed, or (with `--check`) available; absent when this one is the newest.
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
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

/// `smurg update [--check]`.
pub fn run(check: bool, json: bool) -> Result<(), CliError> {
    let from = env!("CARGO_PKG_VERSION");
    let before = daemon()?;
    let exe = std::env::current_exe()?;
    if let Some(why) = uninstall::command_kept_because(&exe) {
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
    let mut sh = Command::new("sh");
    sh.arg("-s")
        .env("SMURG_INSTALL_DIR", dir)
        .env("SMURG_UPDATE", from)
        .env_remove("SMURG_VERSION")
        .env_remove("SMURG_UPDATE_CHECK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if check {
        sh.env("SMURG_UPDATE_CHECK", "1");
    }
    let mut child = sh
        .spawn()
        .map_err(|e| CliError::new(ErrorCode::Internal, format!("sh could not be run: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A script that stops early may close its input before all of it is written.
        let _ = stdin.write_all(INSTALLER.as_bytes());
    }
    let mut to = None;
    let mut updated = false;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            // "Installed: <file> (smurg X.Y.Z (protocol N))", "Available: smurg X.Y.Z (…".
            if let Some(rest) = line.strip_prefix("Installed: ") {
                updated = true;
                to = rest
                    .split("(smurg ")
                    .nth(1)
                    .and_then(|v| v.split([' ', ')']).next())
                    .map(str::to_string);
            } else if let Some(rest) = line.strip_prefix("Available: smurg ") {
                to = rest.split(' ').next().map(str::to_string);
            }
            if !json {
                say!("{line}");
            }
        }
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(CliError::new(
            ErrorCode::Unavailable,
            "the update did not finish (the line above says why); the command was not replaced",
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
            say!("The daemon was started again with the new command. A Claude Code that is an agent joins");
            say!("again by itself at its next prompt.");
        }
        ("left", Some(why)) => {
            say!("The daemon still runs smurg {from}: {why}");
        }
        _ => {}
    }
    // The plugin's files name the version that installed them; `smurg setup` renews them.
    if std::fs::read_to_string(paths.plugin_installed()).is_ok_and(|t| t.lines().next() != to.as_deref()) {
        say!(
            "Next: {} setup   (it renews the plugin in Claude Code and says what is left)",
            exe.display()
        );
    }
    Ok(())
}
