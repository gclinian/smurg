//! `smurg setup` (section 2.1): Claude Code sets smurg up for its person. It starts the daemon in the
//! background, installs the plugin, starts the login, registers the Claude Code that runs it, and says
//! the state and the one next step each time it runs. Also the background start of the daemon
//! ([`start_background`], used by `smurg daemon --background`, which the plugin's `hook wait` runs
//! through [`start_detached`]) and the
//! plugin's install for the agents a person starts themselves ([`install_agent`]).

use crate::client::{self, CliError, Client};
use crate::render;
use serde::Serialize;
use smurg_proto::ErrorCode;
use smurg_proto::local::*;
use smurg_proto::types::{AgentKind, InboxItemKind};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a background start waits for the daemon's socket.
const START_WAIT: Duration = Duration::from_secs(15);
/// The longest time one call of an agent's command (`claude`, `codex`, `agy`) of the plugin install
/// may take.
const CLAUDE_CALL: Duration = Duration::from_secs(20);
/// The log is moved to `daemon.log.1` when it is larger than this at a background start.
const LOG_ROTATE: u64 = 4 * 1024 * 1024;
/// The whole `smurg setup` stays under this (Claude Code's default tool timeout is two minutes).
const SETUP_BUDGET: u64 = 110;
/// `--wait` without a value.
const WAIT_DEFAULT: u64 = 90;
/// The longest time setup waits for one answer of the daemon (a daemon that took the connection and
/// then hangs is reported as one that did not answer).
pub const CALL_LIMIT: Duration = Duration::from_secs(20);
/// How long a start that missed its time waits for its child to end after `SIGTERM`, before `SIGKILL`.
const END_GRACE: Duration = Duration::from_secs(2);
/// smurg's own relay.
const SMURG_RELAY: &str = "https://relay.smurg.ai";
/// The words of the daemon's lock refusal: another daemon holds the state folder.
const ANOTHER_DAEMON: &str = "another smurg daemon is running";

/// What a background start did.
pub struct Started {
    /// True when this call started the daemon; false when one was running already.
    pub started: bool,
    /// The daemon's process id, when this call started it.
    pub pid: Option<u32>,
    /// The log file.
    pub log: PathBuf,
}

/// The paths of the daemon this process talks to (its state folder follows `SMURG_SOCKET` when set).
fn daemon_paths() -> Result<smurg_daemon::StatePaths, CliError> {
    Ok(smurg_daemon::StatePaths::new(client::daemon_state_dir()?))
}

/// The last `n` lines of a log, each made safe to print, joined with ` / `.
pub fn log_tail(path: &Path, n: usize) -> String {
    let mut text = String::new();
    if let Ok(mut f) = std::fs::File::open(path) {
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
        let mut buf = Vec::new();
        let _ = f.take(16 * 1024).read_to_end(&mut buf);
        text = String::from_utf8_lossy(&buf).into_owned();
    }
    let lines: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(crate::sanitize::show_line)
        .collect();
    let from = lines.len().saturating_sub(n);
    lines[from..].join(" / ")
}

/// True when the last line of the log is the daemon's own stop line (`smurg daemon <v> stopped`).
fn log_ends_with_stop(path: &Path) -> bool {
    let tail = log_tail(path, 1);
    tail.starts_with("smurg daemon ") && tail.ends_with(" stopped")
}

/// The environment of a daemon started in the background: this process's, minus the variables Claude
/// Code and smurg sessions set ([`smurg_daemon::config::is_child_env`]); `SMURG_HOME` and
/// `SMURG_CLAUDE_BIN` stay.
fn daemon_env() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os()
        .filter(|(k, v)| match (k.to_str(), v.to_str()) {
            (Some(k), Some(v)) => !smurg_daemon::config::is_child_env(k, v),
            (Some(k), None) => !smurg_daemon::config::is_child_env(k, ""),
            _ => true,
        })
        .collect()
}

/// The start of the error of a background start whose daemon does not answer in time.
const NO_ANSWER: &str = "the daemon did not answer in 15 s";

/// Starts the daemon in the background (section 5.3) unless one answers on the socket already. The
/// child runs `smurg daemon --detached-child` (it calls `setsid` itself), with a log in
/// `run/daemon.log`; once its socket answers, `run/daemon.started` names its pid and the start time.
pub fn start_background() -> Result<Started, CliError> {
    let paths = daemon_paths()?;
    let log = paths.daemon_log();
    let socket = client::socket_path()?;
    if smurg_daemon::local::answers(&socket) {
        return Ok(Started {
            started: false,
            pid: None,
            log,
        });
    }
    let own = smurg_daemon::StatePaths::new(client::state_dir()?);
    if own.socket() != socket {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "SMURG_SOCKET points elsewhere: unset it",
        ));
    }
    smurg_daemon::util::private_dir(&own.run()).map_err(|e| {
        CliError::new(
            ErrorCode::Internal,
            format!("cannot make the folder {}: {e}", own.run().display()),
        )
    })?;
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > LOG_ROTATE) {
        let _ = std::fs::rename(&log, own.run().join("daemon.log.1"));
    }
    let out =
        smurg_daemon::os::private_file(std::fs::OpenOptions::new().read(true).append(true).create(true))
            .open(&log)
            .map_err(|e| {
                CliError::new(
                    ErrorCode::Internal,
                    format!("cannot open the log {}: {e}", log.display()),
                )
            })?;
    let err = out.try_clone()?;
    // Only what this start's child writes may say that another daemon holds the state folder. It is
    // read through this start's own open file: another start may move the log aside meanwhile.
    let mine = out.try_clone()?;
    let log_from = out.metadata().map(|m| m.len()).unwrap_or(0);
    let mut env = daemon_env();
    // The child runs in the home folder: a relative `SMURG_HOME` must stay this one.
    if let Some(h) = std::env::var_os("SMURG_HOME").filter(|v| !v.is_empty()) {
        let abs = std::path::absolute(&h)?;
        env.retain(|(k, _)| k != "SMURG_HOME");
        env.push(("SMURG_HOME".into(), abs.into_os_string()));
    }
    // Without a home folder: the root on Unix, the folder of temporary files on Windows.
    let home = smurg_daemon::util::home_dir()
        .filter(|h| h.is_dir())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                std::env::temp_dir()
            } else {
                PathBuf::from("/")
            }
        });
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["daemon", "--detached-child"])
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .current_dir(home);
    let mut child = smurg_daemon::os::spawn_background(&mut command)
        .map_err(|e| CliError::new(ErrorCode::Internal, format!("cannot start the daemon: {e}")))?;
    let child_pid = child.id();
    let deadline = Instant::now() + START_WAIT;
    let running = |log: PathBuf| Started {
        started: false,
        pid: None,
        log,
    };
    loop {
        if smurg_daemon::local::answers(&socket) {
            // The daemon that answers names its pid. When it is not this start's child, another
            // start won the state folder's lock: that daemon runs, and this child ends. Without an
            // answer to `status` the polling goes on.
            let pid = client::owner_auth()
                .and_then(Client::connect_with)
                .and_then(|mut c| {
                    c.limit_calls(deadline, Duration::from_secs(5));
                    c.call(StatusParams {})
                })
                .map(|st| st.pid);
            match pid {
                Ok(p) if p == child_pid => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    smurg_daemon::util::write_atomic(
                        &paths.daemon_started(),
                        format!("{child_pid}\n{now}\n").as_bytes(),
                    )?;
                    return Ok(Started {
                        started: true,
                        pid: Some(child_pid),
                        log,
                    });
                }
                Ok(_) => return Ok(running(log)),
                Err(_) => {}
            }
        }
        if let Ok(Some(_)) = child.try_wait() {
            if log_since(&mine, log_from).contains(ANOTHER_DAEMON) {
                return Ok(running(log));
            }
            let tail = log_tail(&log, 3);
            return Err(CliError::new(
                ErrorCode::Unavailable,
                format!("the daemon ended at its start: {tail} (log: {})", log.display()),
            ));
        }
        if Instant::now() >= deadline {
            // A failed start leaves nothing behind: its own child is ended.
            end_child(&mut child, END_GRACE);
            return Err(CliError::new(
                ErrorCode::Unavailable,
                format!("{NO_ANSWER}: {} (log: {})", log_tail(&log, 3), log.display()),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Ends a child this process started: `SIGTERM`, then `SIGKILL` when it has not ended after `grace`;
/// it is waited for either way.
fn end_child(child: &mut std::process::Child, grace: Duration) {
    smurg_daemon::os::terminate(child.id());
    let until = Instant::now() + grace;
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Starts the daemon in the background through a short-lived process (`<this exe> daemon
/// --background`, its output discarded, waited for at most [`CALL_LIMIT`]): the daemon is then
/// nobody's child in the caller's process tree. For the plugin's `hook wait`, which runs on inside
/// Claude Code.
pub fn start_detached() -> Result<(), CliError> {
    let mut child = Command::new(std::env::current_exe()?)
        .args(["daemon", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| CliError::new(ErrorCode::Internal, format!("cannot start the daemon: {e}")))?;
    let until = Instant::now() + CALL_LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(_)) => {
                return Err(CliError::new(
                    ErrorCode::Unavailable,
                    "smurg daemon --background failed",
                ));
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                end_child(&mut child, END_GRACE);
                return Err(CliError::new(
                    ErrorCode::Unavailable,
                    "smurg daemon --background did not end in time",
                ));
            }
        }
    }
}

/// The pid of the daemon `run/daemon.started` names, when that process still runs.
fn started_pid(paths: &smurg_daemon::StatePaths) -> Option<u32> {
    read_started(&paths.daemon_started())
        .map(|(pid, _)| pid)
        .filter(|p| pid_alive(*p))
}

/// The detail of a daemon that took the connection and did not answer: `a smurg daemon runs (pid
/// <n>) but did not answer in 20 s; the last log lines: <tail>` (the pid when `run/daemon.started`
/// names a process that runs).
pub fn no_answer_detail() -> (Option<u32>, String) {
    let paths = daemon_paths().ok();
    let pid = paths.as_ref().and_then(started_pid);
    let tail = paths
        .as_ref()
        .map(|p| log_tail(&p.daemon_log(), 3))
        .unwrap_or_default();
    let who = match pid {
        Some(p) => format!("a smurg daemon runs (pid {p})"),
        None => "a smurg daemon runs".to_string(),
    };
    (
        pid,
        format!(
            "{who} but did not answer in {} s; the last log lines: {tail}",
            CALL_LIMIT.as_secs()
        ),
    )
}

/// The text of an open log from byte `from` on (at most 64 KiB of it).
fn log_since(f: &std::fs::File, from: u64) -> String {
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0;
    while n < buf.len() {
        match read_at(f, &mut buf[n..], from + n as u64) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Reads from `f` at byte `at` (the file's own position is not what counts: the file is opened for
/// appending, and on Windows the read moves that position, which an appending file does not use).
fn read_at(f: &std::fs::File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(f, buf, at)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(f, buf, at)
    }
}

/// The marker `run/daemon.started`: the pid and the start time (unix seconds) of a background start.
fn read_started(path: &Path) -> Option<(u32, u64)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let pid = lines.next()?.trim().parse().ok()?;
    let at = lines.next()?.trim().parse().ok()?;
    Some((pid, at))
}

/// True while a process with this id exists.
pub fn pid_alive(pid: u32) -> bool {
    smurg_daemon::os::exists(pid)
}

/// Runs one command of an agent's program (`claude`, `codex`, `agy`): the variables agents set in
/// the processes they start removed (`CODEX_HOME` and the like stay: they choose the person's own
/// configuration), stdin closed, in a process group of its own, for at most [`CLAUDE_CALL`]. Returns
/// whether it succeeded and its output lines (each made safe to print).
pub fn run_agent(agent: AgentKind, program: &str, args: &[&str]) -> Result<(bool, Vec<String>), String> {
    run_program_for(agent, program, args, CLAUDE_CALL)
}

/// After the command ended (or was killed), the longest wait for the rest of its output: a process
/// it left behind may hold its stdout or stderr open.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);

/// How often [`spawn_when_not_busy`] tries, and the pause between tries.
const BUSY_TRIES: u32 = 20;
/// The pause between two tries of [`spawn_when_not_busy`].
const BUSY_PAUSE: Duration = Duration::from_millis(50);

/// Spawns `cmd`, trying again for about a second while the program's file is still open for writing
/// somewhere (`ETXTBSY`): a file that was just written, for example while another thread forked and
/// its child still held the written file open.
fn spawn_when_not_busy(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    let mut tries = 1;
    loop {
        match cmd.spawn() {
            Err(e) if is_text_busy(&e) && tries < BUSY_TRIES => {
                tries += 1;
                std::thread::sleep(BUSY_PAUSE);
            }
            other => return other,
        }
    }
}

/// True for the error of starting a program whose file is open for writing (`ETXTBSY`; Unix only).
fn is_text_busy(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(rustix::io::Errno::TXTBSY.raw_os_error())
    }
    #[cfg(windows)]
    {
        let _ = e;
        false
    }
}

/// [`run_agent`] for Claude Code with a time limit of its own.
#[cfg(all(test, unix))]
fn run_claude_for(claude: &str, args: &[&str], limit: Duration) -> Result<(bool, Vec<String>), String> {
    run_program_for(AgentKind::Claude, claude, args, limit)
}

/// [`run_agent`] with its time limit. The command runs in a process group of its own, which is
/// killed at the limit. Its output is read on threads and collected only until the command ended
/// plus [`OUTPUT_GRACE`], so a process that inherited the pipes never holds the call up.
fn run_program_for(
    agent: AgentKind,
    program: &str,
    args: &[&str],
    limit: Duration,
) -> Result<(bool, Vec<String>), String> {
    use std::sync::mpsc;
    let mut cmd = smurg_daemon::os::command(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    smurg_daemon::os::own_group(&mut cmd);
    for (k, v) in std::env::vars_os() {
        if let (Some(k), Some(v)) = (k.to_str(), v.to_str())
            && smurg_daemon::config::is_child_env(k, v)
        {
            cmd.env_remove(k);
        }
    }
    let mut child = spawn_when_not_busy(&mut cmd)
        .map_err(|e| format!("cannot run {} ({program:?}): {e}", agent.label()))?;
    // The output is read on threads, so a full pipe never blocks the command. Each thread sends its
    // chunks and then `None` at the end of its pipe.
    let (tx, rx) = mpsc::channel::<(usize, Option<Vec<u8>>)>();
    let read = |i: usize, r: Option<Box<dyn Read + Send>>| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            if let Some(mut r) = r {
                let mut buf = [0u8; 8192];
                loop {
                    match r.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.send((i, Some(buf[..n].to_vec()))).is_err() {
                                return;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            let _ = tx.send((i, None));
        });
    };
    read(
        0,
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    read(
        1,
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    drop(tx);
    let deadline = Instant::now() + limit;
    let mut bufs: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut open = 2;
    let mut status = None;
    // Until the command ended: then until both pipes ended or the grace passed.
    let mut read_until: Option<Instant> = None;
    loop {
        if read_until.is_none() {
            match child.try_wait() {
                Ok(Some(st)) => {
                    status = Some(st);
                    read_until = Some(Instant::now() + OUTPUT_GRACE);
                }
                Ok(None) if Instant::now() < deadline => {}
                _ => {
                    smurg_daemon::os::signal_group(child.id(), smurg_daemon::os::Signal::Kill);
                    let _ = child.kill();
                    let _ = child.wait();
                    read_until = Some(Instant::now() + OUTPUT_GRACE);
                }
            }
        }
        if open == 0 && read_until.is_some() {
            break;
        }
        let wait = match read_until {
            Some(t) => match t.checked_duration_since(Instant::now()) {
                Some(d) => d.min(Duration::from_millis(50)),
                None => break,
            },
            None => Duration::from_millis(50),
        };
        match rx.recv_timeout(wait) {
            Ok((i, Some(chunk))) => bufs[i].extend_from_slice(&chunk),
            Ok((_, None)) => open -= 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both threads are gone: only the command's end is left to wait for.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                open = 0;
                if read_until.is_none() {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
    let mut lines = Vec::new();
    for bytes in &bufs {
        lines.extend(
            String::from_utf8_lossy(bytes)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(crate::sanitize::show_line),
        );
    }
    match status {
        Some(st) => Ok((st.success(), lines)),
        None => {
            lines.push(format!(
                "`{} {}` did not end in {} s",
                agent.command(),
                args.join(" "),
                limit.as_secs()
            ));
            Ok((false, lines))
        }
    }
}

/// An agent's command: `$SMURG_CLAUDE_BIN`, `$SMURG_CODEX_BIN` or `$SMURG_AGY_BIN` when set, else
/// `claude`, `codex` or `agy`.
pub fn agent_command(agent: AgentKind) -> String {
    std::env::var(smurg_daemon::Config::agent_bin_var(agent))
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| agent.command().to_string())
}

/// The file of a command: a path is taken as it is (when it is a file), a name is looked for on
/// `PATH`.
pub fn find_command(command: &str) -> Option<PathBuf> {
    if command.contains('/') {
        Some(PathBuf::from(command)).filter(|p| p.is_file())
    } else {
        which(command)
    }
}

/// An agent whose command is found on this computer.
#[derive(Debug, Clone)]
pub struct FoundAgent {
    /// Which agent.
    pub agent: AgentKind,
    /// Its command as configured ([`agent_command`]): what is run.
    pub command: String,
    /// Where that command is.
    pub path: PathBuf,
}

/// The agents whose command is found, in the order of [`AgentKind::ALL`].
pub fn found_agents() -> Vec<FoundAgent> {
    AgentKind::ALL
        .into_iter()
        .filter_map(|agent| {
            let command = agent_command(agent);
            let path = find_command(&command)?;
            Some(FoundAgent { agent, command, path })
        })
        .collect()
}

/// The text for a step that found no agent at all.
pub const NO_AGENT: &str = "none of the commands `claude`, `codex`, `agy` was found: the plugin and the sessions smurg starts need one of them";

/// What [`install_agent`] did.
pub struct Installed {
    /// `smurg@smurg` (Claude Code, Codex) or `smurg` (Antigravity).
    pub plugin: String,
    /// The folder installed from: the marketplace folder (Claude Code, Codex) or the plugin folder
    /// (Antigravity).
    pub marketplace: PathBuf,
    /// What the agent's command printed.
    pub lines: Vec<String>,
}

/// The name an agent's plugin commands use for smurg's plugin.
pub fn plugin_name(agent: AgentKind) -> String {
    match agent {
        AgentKind::Antigravity => "smurg".to_string(),
        _ => format!("smurg@{}", smurg_daemon::plugin::MARKETPLACE_NAME),
    }
}

/// The marker file of an agent's install: `plugin.installed` (Claude Code), else
/// `plugin.installed.<agent>`.
pub fn marker(paths: &smurg_daemon::StatePaths, agent: AgentKind) -> PathBuf {
    match agent {
        AgentKind::Claude => paths.plugin_installed(),
        _ => paths.agent_plugin_installed(agent),
    }
}

/// The commands that install smurg's plugin into an agent from `dir`: first one whose failure is
/// ignored (an earlier install may point at another state folder, or there is none), then the ones
/// that must work.
fn install_commands(agent: AgentKind, dir: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let s = |v: &[&str]| v.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
    let market = smurg_daemon::plugin::MARKETPLACE_NAME;
    let plugin = plugin_name(agent);
    match agent {
        AgentKind::Claude => (
            s(&["plugin", "marketplace", "remove", market]),
            vec![
                s(&["plugin", "marketplace", "add", dir]),
                s(&["plugin", "install", &plugin, "--scope", "user"]),
            ],
        ),
        AgentKind::Codex => (
            s(&["plugin", "marketplace", "remove", market]),
            vec![
                s(&["plugin", "marketplace", "add", dir]),
                s(&["plugin", "add", &plugin]),
            ],
        ),
        AgentKind::Antigravity => (
            s(&["plugin", "uninstall", &plugin]),
            vec![s(&["plugin", "install", dir])],
        ),
    }
}

/// The arguments as `&str`s.
fn argv(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// The commands that remove smurg's plugin from an agent.
pub fn uninstall_commands(agent: AgentKind) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
    let market = smurg_daemon::plugin::MARKETPLACE_NAME;
    let plugin = plugin_name(agent);
    match agent {
        AgentKind::Claude => vec![
            s(&["plugin", "uninstall", &plugin]),
            s(&["plugin", "marketplace", "remove", market]),
        ],
        AgentKind::Codex => vec![
            s(&["plugin", "remove", &plugin]),
            s(&["plugin", "marketplace", "remove", market]),
        ],
        AgentKind::Antigravity => vec![s(&["plugin", "uninstall", &plugin])],
    }
}

/// Installs smurg's plugin into an agent with its command `program` (section 7b): writes the folder
/// it installs from, then runs its install commands ([`install_commands`]), each capped at 20 s. On
/// success writes the agent's marker ([`marker`]: this smurg's version and the folder). The error is
/// the last line the command printed.
pub fn install_agent(agent: AgentKind, program: &str) -> Result<Installed, CliError> {
    let paths = daemon_paths()?;
    let exe = std::env::current_exe()?;
    smurg_daemon::util::private_dir(&paths.root)?;
    smurg_daemon::plugin::write_for(&paths, agent, &exe.to_string_lossy(), crate::SKILL_STUB)?;
    let dir = paths.agent_install_dir(agent);
    let dir_text = dir.to_string_lossy().into_owned();
    let (first, must) = install_commands(agent, &dir_text);
    let fail = |lines: &[String], what: &str| {
        CliError::new(
            ErrorCode::Internal,
            lines
                .last()
                .cloned()
                .unwrap_or_else(|| format!("`{} {what}` failed", agent.command())),
        )
    };
    let mut all = Vec::new();
    let _ = run_agent(agent, program, &argv(&first));
    for args in &must {
        let args = argv(args);
        let (ok, lines) =
            run_agent(agent, program, &args).map_err(|e| CliError::new(ErrorCode::NotFound, e))?;
        all.extend(lines.iter().cloned());
        if !ok {
            return Err(fail(&lines, &args.join(" ")));
        }
    }
    smurg_daemon::util::write_atomic(
        &marker(&paths, agent),
        format!("{}\n{}\n", env!("CARGO_PKG_VERSION"), dir.display()).as_bytes(),
    )?;
    Ok(Installed {
        plugin: plugin_name(agent),
        marketplace: dir,
        lines: all,
    })
}

/// What [`uninstall_agent`] did.
pub struct Uninstalled {
    /// Each command's success, in the order of [`uninstall_commands`].
    pub ok: Vec<bool>,
    /// What the agent's command printed.
    pub lines: Vec<String>,
}

/// Removes smurg's plugin from an agent with its command `program`, and its marker. `Err` when the
/// command cannot be run at all (the marker is left then).
pub fn uninstall_agent(agent: AgentKind, program: &str) -> Result<Uninstalled, String> {
    let mut ok = Vec::new();
    let mut lines = Vec::new();
    for args in uninstall_commands(agent) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (done, out) = run_agent(agent, program, &args)?;
        ok.push(done);
        lines.extend(out);
    }
    if let Ok(paths) = daemon_paths() {
        let _ = std::fs::remove_file(marker(&paths, agent));
    }
    Ok(Uninstalled { ok, lines })
}

/// The text of setup's `done plugin` line for an agent. Claude Code reloads plugins on
/// `/reload-plugins` (said here to a person only: an agent gets it in its `Next:` line); Codex and
/// Antigravity load a plugin only when they start, and Codex then asks its person once to trust the
/// new hooks.
pub fn installed_line(agent: AgentKind, person: bool) -> String {
    match agent {
        AgentKind::Claude if person => "installed for Claude Code (user scope) (in each Claude Code that is open, type /reload-plugins, or start a new one)".to_string(),
        AgentKind::Claude => "installed for Claude Code (user scope)".to_string(),
        AgentKind::Codex => format!("installed for Codex. A Codex that is open loads it at its next start. {CODEX_TRUST}"),
        AgentKind::Antigravity => {
            "installed for Antigravity. An Antigravity that is open loads it at its next start".to_string()
        }
    }
}

/// What Codex asks after smurg's plugin was installed, and the answer.
pub const CODEX_TRUST: &str = "At that start Codex asks to trust smurg's hooks (\"Hooks need review\"): choose \"Trust all and continue\"";

/// True when the marker of `agent` names this smurg's version: installed by this smurg (Claude Code
/// reads its plugin in place, the others hold a copy that an update makes old).
fn plugin_marked(agent: AgentKind) -> bool {
    let Ok(paths) = daemon_paths() else {
        return false;
    };
    match agent {
        AgentKind::Claude => std::fs::read_to_string(paths.plugin_installed())
            .is_ok_and(|t| t.lines().next() == Some(env!("CARGO_PKG_VERSION"))),
        _ => smurg_daemon::config::agent_plugin_installed(&paths, agent),
    }
}

// ---------------------------------------------------------------------------------------------------
// The report

/// One step of the report.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Step {
    /// command, claude, codex, agy (an agent's command), agents (no agent's command found), daemon,
    /// plugin, login, workspace, agent, wake or default.
    pub step: &'static str,
    /// ok, done, wait, todo, note, warn, skip or fail.
    pub state: &'static str,
    /// The text after the colon.
    pub detail: String,
    /// The login page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The login code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Seconds until the login code expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    /// The workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The agent's address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// An inbox item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The daemon's log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// The agent a line of the steps `claude`, `codex`, `agy` and `plugin` is about: `claude`,
    /// `codex` or `antigravity`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<&'static str>,
}

/// A step about one agent ([`Step::agent`]).
fn agent_step(
    step_name: &'static str,
    agent: AgentKind,
    state: &'static str,
    detail: impl Into<String>,
) -> Step {
    Step {
        agent: Some(agent.as_str()),
        ..step(step_name, state, detail)
    }
}

fn step(step: &'static str, state: &'static str, detail: impl Into<String>) -> Step {
    Step {
        step,
        state,
        detail: detail.into(),
        ..Step::default()
    }
}

/// This machine, in the report.
#[derive(Debug, Clone, Serialize)]
pub struct MachineRef {
    /// The machine id.
    pub id: String,
    /// The machine name.
    pub name: String,
}

/// The one next step.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Next {
    /// What to tell the user.
    pub tell_user: Option<String>,
    /// What to ask the user.
    pub ask_user: Option<String>,
    /// The command to run then.
    pub run: Option<String>,
    /// The whole `Next:` line, as it speaks to an agent.
    pub text: String,
    /// The same row as it speaks to a person in their own terminal (no "tell your user").
    pub person: String,
}

/// `smurg setup --json`.
#[derive(Debug, Clone, Serialize)]
pub struct SetupReport {
    /// This smurg's version.
    pub version: String,
    /// This machine, when the daemon answered.
    pub machine: Option<MachineRef>,
    /// Nothing is left to do.
    pub ready: bool,
    /// The steps.
    pub steps: Vec<Step>,
    /// The next step.
    pub next: Next,
}

/// The arguments of `smurg setup`.
pub struct SetupArgs {
    /// `--wait [SECS]`.
    pub wait: Option<Option<u64>>,
    /// `--workspace`.
    pub workspace: Option<smurg_proto::ids::WorkspaceId>,
    /// `--name`.
    pub name: Option<String>,
    /// `--json`.
    pub json: bool,
}

/// What steps 5 to 8 found, for the `Next:` line and for `--wait`.
#[derive(Default)]
struct Later {
    steps: Vec<Step>,
    login_wait: Option<(String, String)>,
    /// The login could not be started (no code to show).
    login_fail: bool,
    /// The second round of `--wait` started no new login: the next `smurg setup` does.
    login_later: bool,
    /// The agent step failed.
    agent_fail: bool,
    join_wait: Option<(String, Option<String>)>,
    /// The last try of the waiting join found no machine of the workspace's owner online.
    no_owner_online: bool,
    join_fail: bool,
    workspace_todo: bool,
    agent_several: bool,
    wake_wait: bool,
    wake_note: bool,
    machine_join: Option<(String, String, String)>,
    address: Option<String>,
    status: Option<StatusResult>,
    /// The step being checked (the one that failed when the checks ended with an error).
    at: &'static str,
    /// The agent that runs setup, when known.
    agent: Option<AgentKind>,
}

impl Later {
    /// The checks ended with an error at the step `at`: that step fails with the error, the steps
    /// after it are not checked, and the report is printed all the same.
    fn failed(&mut self, e: &CliError) {
        let at = if self.at.is_empty() { "login" } else { self.at };
        self.steps.push(step(at, "fail", render::l(&e.message)));
        // At the login only the `status` after a `login.start` that worked can fail this way: the
        // login did start, so the login's own row (it could not be started) does not apply.
        if at == "agent" {
            self.agent_fail = true;
        }
        let order = ["login", "workspace", "agent", "wake"];
        let after = order.iter().position(|s| *s == at).map_or(0, |i| i + 1);
        for s in &order[after..] {
            self.steps
                .push(step(s, "skip", "not checked (a step above failed)"));
        }
    }
}

/// The state of the daemon as `--wait` watches it: the account, the login code, the waiting joins,
/// the workspaces.
fn wait_key(st: &StatusResult) -> (bool, Option<String>, Vec<String>, usize) {
    (
        st.account.is_some(),
        st.login.as_ref().map(|l| l.user_code.clone()),
        st.joins
            .iter()
            .filter(|j| j.waiting)
            .map(|j| j.workspace.to_string())
            .collect(),
        st.workspaces.len(),
    )
}

/// The relay note of a login line.
fn relay_note(relay: &str) -> String {
    if relay.trim_end_matches('/') == SMURG_RELAY {
        String::new()
    } else {
        format!(" (relay {}, not smurg's own)", render::l(relay))
    }
}

/// `smurg setup`.
pub fn run(args: SetupArgs) -> Result<(), CliError> {
    let began = Instant::now();
    // A person in their own terminal: no Claude Code and no session runs this command.
    let person = !crate::inside::in_session();
    let budget_end = began + Duration::from_secs(SETUP_BUDGET);
    let mut steps: Vec<Step> = Vec::new();

    // 1. command
    let exe = std::env::current_exe()?;
    let exe_c = smurg_daemon::os::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    let cmd = if which("smurg").is_some_and(|p| runs_this_smurg(&p, &exe, &exe_c)) {
        steps.push(step("command", "ok", "smurg is on PATH"));
        "smurg".to_string()
    } else {
        let abs = exe_c.to_string_lossy().into_owned();
        steps.push(step(
            "command",
            "warn",
            format!(
                "{abs} is not on PATH here: use the full path (Claude Code's plugin adds `smurg` to its PATH once it is loaded; for Codex and Antigravity smurg's skill names the full path)"
            ),
        ));
        abs
    };

    // 2. the agents: one line for each whose command is found; none at all fails.
    let agents = found_agents();
    for a in &agents {
        steps.push(agent_step(
            a.agent.command(),
            a.agent,
            "ok",
            a.path.to_string_lossy().into_owned(),
        ));
    }
    let claude_fail = agents.is_empty();
    if claude_fail {
        steps.push(step("agents", "fail", NO_AGENT));
    }

    // 3. daemon
    let paths = daemon_paths()?;
    let log = paths.daemon_log();
    let mut daemon_fail = false;
    let mut started_pid = None;
    if !smurg_daemon::local::answers(&client::socket_path()?) {
        if let Some((pid, at)) = read_started(&paths.daemon_started()) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let ago = now.saturating_sub(at);
            if !pid_alive(pid) && ago < 600 && !log_ends_with_stop(&log) {
                steps.push(step(
                    "daemon",
                    "warn",
                    format!(
                        "the daemon smurg started {} min ago is gone (did it end with the command that started it? an agent's sandbox does that: run smurg outside the sandbox)",
                        ago / 60
                    ),
                ));
            }
        }
        match start_background() {
            Ok(s) => started_pid = s.pid.or(Some(0)),
            Err(e) => {
                daemon_fail = true;
                // The spec's text for a daemon that does not answer in time; any other failure (it
                // ended at its start, `run/` or the log could not be made) keeps its own message.
                let detail = if e.message.starts_with(NO_ANSWER) {
                    format!(
                        "did not answer in 15 s; the last log lines: {}",
                        log_tail(&log, 3)
                    )
                } else {
                    e.message
                };
                let mut st = step("daemon", "fail", detail);
                st.log = Some(log.to_string_lossy().into_owned());
                steps.push(st);
            }
        }
    }
    // A daemon that does not take the connection right after its start is a failed step too: the
    // report is printed all the same.
    let mut c = None;
    if !daemon_fail {
        match Client::connect() {
            Ok(mut cl) => {
                cl.limit_calls(budget_end, CALL_LIMIT);
                c = Some(cl);
            }
            Err(e) => {
                daemon_fail = true;
                let mut st = step("daemon", "fail", e.message);
                st.log = Some(log.to_string_lossy().into_owned());
                steps.push(st);
            }
        }
    }
    let mut older = false;
    let mut status: Option<StatusResult> = None;
    // A daemon that took the connection and gave no answer: the pid of it, when known.
    let mut no_answer: Option<Option<u32>> = None;
    if let Some(cl) = c.as_mut() {
        match probe(cl)? {
            Ok((st, o)) => {
                status = st;
                older = o;
            }
            Err(e) => {
                // A daemon that took the connection and then did not answer is a failed step too.
                daemon_fail = true;
                let detail = if e.code == ErrorCode::Timeout {
                    let (pid, detail) = no_answer_detail();
                    no_answer = Some(pid);
                    detail
                } else {
                    render::l(&e.message)
                };
                let mut st = step("daemon", "fail", detail);
                st.log = Some(log.to_string_lossy().into_owned());
                steps.push(st);
            }
        }
    }
    if daemon_fail {
        c = None;
    }
    if c.is_some() {
        let mut line = match (&status, started_pid) {
            (Some(st), Some(_)) => step(
                "daemon",
                "done",
                format!(
                    "started in the background (pid {}); log: {}",
                    st.pid,
                    log.display()
                ),
            ),
            (None, Some(p)) => step(
                "daemon",
                "done",
                format!("started in the background (pid {p}); log: {}", log.display()),
            ),
            (Some(st), None) => step(
                "daemon",
                "ok",
                format!("running (smurg {}, pid {})", render::l(&st.version), st.pid),
            ),
            (None, None) => step("daemon", "ok", "running (an older smurg)"),
        };
        if started_pid.is_some() {
            line.log = Some(log.to_string_lossy().into_owned());
        }
        steps.push(line);
        if older {
            let v = status
                .as_ref()
                .map(|s| render::l(&s.version))
                .unwrap_or_else(|| "an older version".to_string());
            steps.push(step(
                "daemon",
                "warn",
                format!(
                    "runs smurg {v}, this command is {}: the new steps need the new daemon",
                    env!("CARGO_PKG_VERSION")
                ),
            ));
        }
    }

    // 4. plugin: for each agent found, unless this smurg installed it already.
    let mut plugin_fail: Vec<AgentKind> = Vec::new();
    let mut plugin_done: Vec<AgentKind> = Vec::new();
    if claude_fail {
        steps.push(step("plugin", "skip", "without an agent's command"));
    }
    for a in &agents {
        if plugin_marked(a.agent) {
            steps.push(agent_step(
                "plugin",
                a.agent,
                "ok",
                format!("installed for {}", a.agent.label()),
            ));
            continue;
        }
        match install_agent(a.agent, &a.command) {
            Ok(_) => {
                plugin_done.push(a.agent);
                steps.push(agent_step(
                    "plugin",
                    a.agent,
                    "done",
                    installed_line(a.agent, person),
                ));
            }
            Err(e) => {
                plugin_fail.push(a.agent);
                let verb = if a.agent == AgentKind::Codex {
                    "add"
                } else {
                    "install"
                };
                steps.push(agent_step(
                    "plugin",
                    a.agent,
                    "fail",
                    format!("{} plugin {verb} failed: {}", a.agent.command(), e.message),
                ));
            }
        }
    }

    // 5 to 8
    let skip_why = if no_answer.is_some() {
        // The fail line above says a daemon runs: the reason is that it did not answer.
        Some("(the daemon did not answer)")
    } else if daemon_fail {
        Some("(no daemon)")
    } else if older {
        Some("(the daemon runs an older smurg)")
    } else {
        None
    };
    let mut later = match (skip_why, c.as_mut(), status.clone()) {
        (None, Some(c), Some(st)) => {
            let mut l = Later::default();
            if let Err(e) = later_steps(c, st, &args, &cmd, false, true, person, &mut l) {
                l.failed(&e);
            }
            l
        }
        _ => {
            let why = skip_why.unwrap_or("(no daemon)");
            let mut l = Later::default();
            for s in ["login", "workspace", "agent", "wake"] {
                l.steps.push(step(s, "skip", format!("not checked {why}")));
            }
            l
        }
    };
    // --wait: while the login or a join waits, watch `status` until it changes, then once more.
    if let (Some(wait), None, Some(c)) = (args.wait, skip_why, c.as_mut())
        && (later.login_wait.is_some() || later.join_wait.is_some())
    {
        let budget = wait_budget(wait.unwrap_or(WAIT_DEFAULT), began.elapsed());
        if budget >= 5 {
            let until = Instant::now() + Duration::from_secs(budget);
            let before = later.status.as_ref().map(wait_key);
            let mut now_st = None;
            // The loop never passes its deadline, its calls included; an error ends the waiting,
            // and the report is the one of the last status.
            c.limit_calls(until, CALL_LIMIT);
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                std::thread::sleep(left.min(Duration::from_secs(2)));
                let Ok(st) = c.call(StatusParams {}) else {
                    break;
                };
                let changed = Some(wait_key(&st)) != before;
                now_st = Some(st);
                if changed {
                    break;
                }
            }
            c.limit_calls(budget_end, CALL_LIMIT);
            // A second round that fails keeps the report of the first.
            if let Some(st) = now_st {
                let registered = later.wake_note;
                // Too little of the budget is left for a new login to be confirmed: the next
                // `smurg setup` starts one.
                let may_login = second_round_may_login(began.elapsed());
                let mut l = Later::default();
                if later_steps(c, st, &args, &cmd, registered, may_login, person, &mut l).is_ok() {
                    later = l;
                }
            }
        }
    }
    steps.extend(later.steps.iter().cloned());
    let status = later.status.clone().or(status);

    // default
    match (&status, skip_why) {
        (Some(st), None) => steps.push(step(
            "default",
            "ok",
            format!(
                "members without a grant of their own: {}, mail {} (to make them wait for {}: {cmd} grant --default --mail ask)",
                render::role(st.default_grant.role),
                render::policy(st.default_grant.mail),
                if person { "you" } else { "your user" }
            ),
        )),
        _ => steps.push(step(
            "default",
            "skip",
            format!("not checked {}", skip_why.unwrap_or("(no daemon)")),
        )),
    }

    let ready = is_ready(older, &steps);
    // An older daemon that refused `status` (the owner token) to this Claude Code refuses it `stop`
    // too: a 0.8.3 daemon counts the processes of every registered Claude Code as an agent's.
    let older = match (older, &status) {
        (false, _) => Older::No,
        (true, Some(_)) => Older::Api,
        (true, None) if client::started_session().is_some() => Older::RefusedInSession,
        (true, None) => Older::RefusedRegistered,
    };
    let next = next_step(&NextIn {
        cmd: &cmd,
        daemon_fail,
        no_answer,
        older,
        claude_fail,
        plugin_fail: &plugin_fail,
        plugin_done: &plugin_done,
        later: &later,
        ready,
    });
    let report = SetupReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        machine: status.as_ref().map(|s| MachineRef {
            id: s.machine_id.to_string(),
            name: s.machine_name.clone(),
        }),
        ready,
        steps,
        next,
    };
    if args.json {
        let s = serde_json::to_string_pretty(&report)
            .map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
        say!("{s}");
        return Ok(());
    }
    for s in &report.steps {
        say!("{} {}: {}", s.state, s.step, s.detail);
    }
    say!("ready: {}", if report.ready { "yes" } else { "no" });
    // The last line speaks to whoever runs the command: an agent, or a person in their terminal.
    if person {
        say!("Next: {}", report.next.person);
    } else {
        say!("Next: {}", report.next.text);
    }
    Ok(())
}

/// `ready`: no step failed, waits or is left to do, the daemon is not an older smurg, and the wake
/// step is not left for the next run (`note wake`: this run registered this Claude Code, so whether
/// smurg can wake it shows only then).
fn is_ready(older: bool, steps: &[Step]) -> bool {
    !older
        && !steps
            .iter()
            .any(|s| matches!(s.state, "fail" | "wait" | "todo") || (s.step == "wake" && s.state == "note"))
}

/// Step 3's questions to a daemon that took the connection: the standing of this process's session,
/// then `status` with the owner token. `Ok(Ok((status, older)))` goes on; `Ok(Err(e))` is a daemon
/// that did not answer (a failed step); `Err` ends setup (a `member` session, or an `owner_only` that
/// is no sign of an older daemon).
#[allow(clippy::type_complexity)]
fn probe(c: &mut Client) -> Result<Result<(Option<StatusResult>, bool), CliError>, CliError> {
    let me = match c.session_me() {
        Ok(m) => m,
        Err(e) => return Ok(Err(e)),
    };
    if me.as_ref().and_then(|m| m.standing) == Some(Standing::Member) {
        return Err(CliError::member_only("setup"));
    }
    match c.call(StatusParams {}) {
        Ok(st) => {
            let older = st.api < LOCAL_API;
            Ok(Ok((Some(st), older)))
        }
        // A 0.8.3 daemon refuses a registered Claude Code the owner token, and answers its
        // `session.me` without a standing. No session, or a link the daemon refuses (`unauthorized`:
        // a stale or stolen one), is no sign of an older daemon: the refusal stands.
        Err(e) if e.code == ErrorCode::OwnerOnly => {
            if me.as_ref().is_some_and(|m| m.standing.is_none()) {
                Ok(Ok((None, true)))
            } else {
                Err(e)
            }
        }
        Err(e) => Ok(Err(e)),
    }
}

/// How long `--wait` waits: what was asked (at most [`SETUP_BUDGET`]), and no longer than what is
/// left of the run's [`SETUP_BUDGET`] after `spent`.
fn wait_budget(want: u64, spent: Duration) -> u64 {
    want.min(SETUP_BUDGET)
        .min(SETUP_BUDGET.saturating_sub(spent.as_secs().saturating_add(1)))
}

/// The second round of `--wait` starts a new login only while at least this much of the run's budget
/// is left (a login started later could not be confirmed and waited for in this run).
const LOGIN_ROUND_LEFT: u64 = 30;

/// True when the second round of `--wait`, after `spent`, may start a new login.
fn second_round_may_login(spent: Duration) -> bool {
    SETUP_BUDGET.saturating_sub(spent.as_secs()) >= LOGIN_ROUND_LEFT
}

/// Steps 5 to 8 (login, workspace, agent, wake), into `l`. `cmd` is how later lines name smurg.
/// `registered` is true when an earlier round of this run registered this Claude Code; `may_login`
/// is false when no new login may be started (the line then says the login as it is). `person` is
/// true when a person runs it in their own terminal (no Claude Code to register). Every call to
/// the daemon keeps the limit of `c` ([`Client::limit_calls`]). On an error `l` holds the steps before
/// it, and `l.at` names the step that failed.
#[allow(clippy::too_many_arguments)]
fn later_steps(
    c: &mut Client,
    mut st: StatusResult,
    args: &SetupArgs,
    cmd: &str,
    registered: bool,
    may_login: bool,
    person: bool,
    l: &mut Later,
) -> Result<(), CliError> {
    // 5. login
    l.at = "login";
    if let Some(a) = &st.account {
        l.steps.push(step(
            "login",
            "ok",
            format!(
                "{} <{}> at {}{}",
                render::l(&a.name),
                render::l(&a.email),
                render::l(&a.relay),
                relay_note(&a.relay)
            ),
        ));
    } else {
        if st.login.is_none() {
            if let Some(e) = &st.login_error {
                l.steps.push(step("login", "fail", render::l(e)));
            }
            if !may_login {
                if st.login_error.is_none() {
                    l.steps.push(step(
                        "login",
                        "todo",
                        format!("not logged in (the next {cmd} setup starts a login)"),
                    ));
                }
                l.login_later = true;
            } else {
                match c.call(LoginStartParams { relay: None }) {
                    Ok(_) => st = c.call(StatusParams {})?,
                    Err(e) => l.steps.push(step("login", "fail", render::l(&e.message))),
                }
            }
        }
        if let Some(p) = &st.login {
            let mins = p.expires_in.div_ceil(60);
            let mut s = step(
                "login",
                "wait",
                format!(
                    "open {} and confirm the code {} ({mins} min left){}",
                    render::l(&p.verification_uri),
                    render::l(&p.user_code),
                    relay_note(&p.relay)
                ),
            );
            s.url = Some(p.verification_uri.clone());
            s.code = Some(p.user_code.clone());
            s.expires_in = Some(p.expires_in);
            l.steps.push(s);
            l.login_wait = Some((p.verification_uri.clone(), p.user_code.clone()));
        } else if !l.login_later {
            // The login could not be started: no code to show.
            l.login_fail = true;
        }
    }

    // 6. workspace
    l.at = "workspace";
    let mut any = false;
    for w in &st.workspaces {
        any = true;
        let git = Path::new(&w.folder).join(".git").exists();
        let mut s = if git {
            step(
                "workspace",
                "ok",
                format!("{} ({}) in {}", render::l(&w.name), w.id, render::l(&w.folder)),
            )
        } else {
            step(
                "workspace",
                "note",
                format!(
                    "{} ({}) in {} (not a git repository: tasks with --worktree new: will not run here)",
                    render::l(&w.name),
                    w.id,
                    render::l(&w.folder)
                ),
            )
        };
        s.workspace = Some(w.id.to_string());
        l.steps.push(s);
    }
    // A join that gave up is no step once its workspace is here (it got in another way).
    for j in st
        .joins
        .iter()
        .filter(|j| j.waiting || !st.workspaces.iter().any(|w| w.id == j.workspace))
    {
        any = true;
        let mut s = if j.waiting {
            if l.join_wait.is_none() {
                l.join_wait = Some((render::l(&j.name), j.machine.as_deref().map(render::l)));
                l.no_owner_online = j
                    .last_error
                    .as_deref()
                    .is_some_and(|e| e.starts_with(NO_OWNER_ONLINE));
            }
            step(
                "workspace",
                "wait",
                format!(
                    "joining {}: waiting for the owner's machine to allow this one ({}){}",
                    render::l(&j.name),
                    render::waited(j.since),
                    render::last_try(j)
                ),
            )
        } else {
            l.join_fail = true;
            step(
                "workspace",
                "fail",
                format!(
                    "joining {} stopped: {}",
                    render::l(&j.name),
                    render::l(j.error.as_deref().unwrap_or("it gave up"))
                ),
            )
        };
        s.workspace = Some(j.workspace.to_string());
        l.steps.push(s);
    }
    for w in st.workspaces.iter().filter(|w| w.owner && w.damaged.is_none()) {
        let Ok(inbox) = c.call(InboxListParams {
            workspace: Some(w.id),
        }) else {
            continue;
        };
        for i in inbox.items {
            if let InboxItemKind::MachineJoin {
                machine_name,
                name: member,
                ..
            } = &i.item
            {
                any = true;
                let mut s = step(
                    "workspace",
                    "wait",
                    format!(
                        "{} ({}) waits for your allow: item {}",
                        render::l(machine_name),
                        render::l(member),
                        i.id
                    ),
                );
                s.item = Some(i.id.to_string());
                s.workspace = Some(w.id.to_string());
                l.steps.push(s);
                l.machine_join
                    .get_or_insert_with(|| (render::l(machine_name), render::l(member), i.id.to_string()));
            }
        }
    }
    if !any {
        l.workspace_todo = true;
        l.steps.push(step("workspace", "todo", "none on this computer"));
    }

    // 7. agent
    l.at = "agent";
    let started = client::started_session().is_some();
    // The agent this runs in, for the texts: the one found by its process, else the session smurg
    // started (its record says which agent runs there).
    let me_agent = match client::current_agent() {
        Some(a) => Some(a.kind),
        None if started => c.session_me().ok().flatten().and_then(|m| m.session.agent_kind()),
        None => None,
    };
    l.agent = me_agent;
    let label = me_agent.map_or("agent", AgentKind::label);
    let mut registered_now = registered;
    let mut is_agent = false;
    if person {
        l.steps.push(step("agent", "skip", "not inside an agent"));
    } else if client::current_agent().is_none() && !started {
        l.steps.push(step("agent", "skip", "not run by an agent"));
    } else if let Some(me) = c.session_me()? {
        is_agent = true;
        let addr = render::l(&me.address);
        let mut s = step("agent", "ok", format!("{addr} (people commands: yes)"));
        s.address = Some(me.address.clone());
        l.address = Some(me.address.clone());
        l.steps.push(s);
    } else if st.workspaces.is_empty() {
        l.steps
            .push(step("agent", "todo", "not an agent yet (no workspace)"));
    } else if let Some(agent) = client::current_agent() {
        let cwd = std::env::current_dir()?;
        let mut reg = Client::connect_with(client::owner_auth()?)?;
        if let Some((until, each)) = c.call_limit() {
            reg.limit_calls(until, each);
        }
        // An older daemon would take another agent for a Claude Code.
        let r = if agent.kind != smurg_proto::types::AgentKind::Claude
            && st.api < smurg_proto::local::API_AGENTS
        {
            Err(CliError::new(
                ErrorCode::Conflict,
                format!(
                    "the running daemon is smurg {}: restart it (smurg stop, then smurg setup)",
                    st.version
                ),
            ))
        } else {
            reg.call(SessionRegisterParams {
                workspace: args.workspace,
                cwd: cwd.to_string_lossy().into_owned(),
                name: args.name.clone(),
                title: None,
                claude_pid: agent.pid,
                agent: agent.kind.wire(),
                agent_session: agent.session,
                auto: false,
            })
        };
        match r {
            Ok(r) => {
                is_agent = true;
                registered_now = true;
                let mut s = step("agent", "done", render::l(&r.address));
                s.address = Some(r.address.clone());
                l.address = Some(r.address.clone());
                l.steps.push(s);
            }
            Err(e) if e.code == ErrorCode::BadRequest && e.message.contains("several workspaces") => {
                l.agent_several = true;
                let names: Vec<String> = st
                    .workspaces
                    .iter()
                    .map(|w| format!("{} ({})", render::l(&w.name), w.id))
                    .collect();
                l.steps.push(step(
                    "agent",
                    "todo",
                    format!("this folder is in no workspace; workspaces: {}", names.join(", ")),
                ));
            }
            Err(e) => {
                l.agent_fail = true;
                l.steps.push(step("agent", "fail", render::l(&e.message)));
            }
        }
    } else {
        l.steps.push(step("agent", "skip", "not run by an agent"));
    }

    // 8. wake
    l.at = "wake";
    let registered_antigravity = me_agent == Some(AgentKind::Antigravity) && !started;
    if started {
        l.steps.push(step(
            "wake",
            "skip",
            format!("smurg started this {label}: smurg wakes it by itself"),
        ));
    } else if person {
        l.steps.push(step("wake", "skip", "not inside an agent"));
    } else if !is_agent {
        l.steps.push(step("wake", "skip", "not an agent"));
    } else if std::env::var("CLAUDE_CODE_SESSION_ATTENDED").as_deref() == Ok("0") {
        l.steps.push(step(
            "wake",
            "skip",
            format!("a run nobody attends reads mail with {cmd} check --wait"),
        ));
    } else if !registered_now && c.session_me()?.is_some_and(|m| m.hooks) {
        if registered_antigravity {
            // Section 7b: nothing reaches an idle Antigravity from outside.
            l.steps.push(step(
                "wake",
                "warn",
                format!(
                    "smurg cannot wake an idle Antigravity: it tells this one about mail when its turn ends, and {cmd} check reads it"
                ),
            ));
        } else {
            l.steps
                .push(step("wake", "ok", format!("smurg can wake this {label}")));
        }
    } else if registered_now {
        l.wake_note = true;
        l.steps
            .push(step("wake", "note", "checked on the next smurg setup"));
    } else {
        l.wake_wait = true;
        l.steps.push(step(
            "wake",
            "wait",
            format!("the plugin is installed but not loaded in this {label}"),
        ));
    }
    l.status = Some(st);
    Ok(())
}

/// Whether the daemon runs an older smurg, and how setup found out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Older {
    /// It does not.
    No,
    /// `status` answered with a lower `api`: `smurg stop` works from here.
    Api,
    /// `status` was refused to a Claude Code that registered itself (a 0.8.3 daemon refuses the owner
    /// token to the processes of every registered Claude Code): `smurg stop` works only after `smurg
    /// session leave`.
    RefusedRegistered,
    /// `status` was refused in a session that daemon started: `smurg stop` is refused here; the user
    /// runs it in a terminal of their own.
    RefusedInSession,
}

/// What the `Next:` line is chosen from.
struct NextIn<'a> {
    cmd: &'a str,
    daemon_fail: bool,
    /// The daemon took the connection and did not answer (its pid, when known).
    no_answer: Option<Option<u32>>,
    older: Older,
    /// No agent's command was found.
    claude_fail: bool,
    /// The agents whose plugin install failed in this run.
    plugin_fail: &'a [AgentKind],
    /// The agents this run installed the plugin for.
    plugin_done: &'a [AgentKind],
    later: &'a Later,
    ready: bool,
}

/// One row of the `Next:` table: its text for an agent (`text`, with what it tells or asks its user
/// and the command it runs) and its text for a person in their own terminal (`person`).
fn row(
    text: String,
    person: String,
    tell_user: Option<String>,
    ask_user: Option<String>,
    run: Option<String>,
) -> Next {
    Next {
        tell_user,
        ask_user,
        run,
        text,
        person,
    }
}

/// A row that tells the user `t`, then runs `run`: the person's text is `t` itself.
fn tell_row(t: String, run: Option<String>) -> Next {
    let (text, person) = match &run {
        Some(r) => (
            format!("tell your user: {t}. Then run: {r}"),
            format!("{t}. Then run: {r}"),
        ),
        None => (format!("tell your user: {t}"), t.clone()),
    };
    row(text, person, Some(t), None, run)
}

/// A row that only runs `run`.
fn run_row(run: String) -> Next {
    row(
        format!("run: {run}"),
        format!("run: {run}"),
        None,
        None,
        Some(run),
    )
}

/// The sentence a person reads after the plugin was installed or is not loaded: what to do in each
/// Claude Code that is open.
const RELOAD_FOR_PERSON: &str = "in each Claude Code that is open, type /reload-plugins (or start a new one); a Claude Code opened in a workspace folder becomes an agent by itself";

/// The one `Next:` line: the first row of the table of section 2.1 that applies, with its text for an
/// agent and its text for a person.
fn next_step(n: &NextIn<'_>) -> Next {
    let cmd = n.cmd;
    let l = n.later;
    let label = l.agent.map_or("agent", AgentKind::label);
    if let Some(pid) = n.no_answer {
        // A daemon that runs and does not answer: `smurg daemon` would fail (another daemon runs);
        // stopping it ends its sessions, so the user decides.
        let a = "whether to stop that daemon (its sessions end)".to_string();
        let run = format!("{cmd} setup");
        let (how, person) = match pid {
            Some(p) => (
                format!("kill {p}"),
                format!(
                    "a smurg daemon runs but does not answer. To stop it (its sessions end): kill {p}, then run: {run}"
                ),
            ),
            None => (
                "they stop it in a terminal of their own".to_string(),
                format!(
                    "a smurg daemon runs but does not answer. To stop it (its sessions end), stop it where it runs, then run: {run}"
                ),
            ),
        };
        return row(
            format!("ask your user {a}. Only if they say yes: {how}, then run: {run}"),
            person,
            None,
            Some(a),
            Some(run),
        );
    }
    if n.daemon_fail {
        let t = format!(
            "smurg could not start its daemon (see the log above). They can run \"{cmd} daemon\" in a terminal of their own"
        );
        return row(
            format!("tell your user: {t}; then run: {cmd} setup"),
            format!(
                "smurg could not start its daemon (see the log above). Run \"{cmd} daemon\" in a terminal of its own; then run: {cmd} setup"
            ),
            Some(t),
            None,
            Some(format!("{cmd} setup")),
        );
    }
    let a = "whether to restart smurg's daemon (the sessions smurg started end)".to_string();
    let run = match n.older {
        Older::No => None,
        Older::Api => Some(format!("{cmd} stop, then {cmd} setup")),
        Older::RefusedRegistered => Some(format!("{cmd} session leave, then {cmd} stop, then {cmd} setup")),
        Older::RefusedInSession => {
            let t = format!(
                "smurg's daemon runs an older smurg, which refuses {cmd} stop in this session. If they want it restarted (the sessions smurg started end, this one too), they run \"{cmd} stop\" in a terminal of their own, then \"{cmd} setup\""
            );
            return row(
                format!("tell your user: {t}"),
                format!(
                    "smurg's daemon runs an older smurg, which refuses {cmd} stop in this session. To restart it (the sessions smurg started end, this one too), run \"{cmd} stop\" in a terminal of your own, then \"{cmd} setup\""
                ),
                Some(t),
                None,
                None,
            );
        }
    };
    if let Some(run) = run {
        return row(
            format!("ask your user {a}. Only if they say yes, run: {run}"),
            format!(
                "smurg's daemon runs an older smurg. To restart it (the sessions smurg started end), run: {run}"
            ),
            None,
            Some(a),
            Some(run),
        );
    }
    if let Some((uri, code)) = &l.login_wait {
        let t = format!("open {} and confirm the code {}", render::l(uri), render::l(code));
        let run = format!("{cmd} setup --wait");
        return row(
            format!("tell your user: {t}. Then run: {run}"),
            format!("{t}, then run: {run}"),
            Some(t),
            None,
            Some(run),
        );
    }
    if l.login_fail {
        return tell_row(
            "smurg could not start the login (the line above)".to_string(),
            Some(format!("{cmd} setup")),
        );
    }
    if l.login_later {
        return run_row(format!("{cmd} setup"));
    }
    if let Some((name, machine)) = &l.join_wait {
        let run = format!("{cmd} setup --wait");
        if l.no_owner_online {
            return tell_row(
                "no computer of the workspace's owner is online now; smurg keeps trying".to_string(),
                Some(run),
            );
        }
        // The owner's machine that answered names itself in the roster it offered; before its first
        // answer only the workspace is known.
        let (who, yours) = match machine {
            Some(m) => (format!("their computer {m}"), format!("your computer {m}")),
            None => (
                format!("their computer that is in the workspace {name}"),
                format!("your computer that is in the workspace {name}"),
            ),
        };
        let rest = "must allow this one (there: smurg inbox, or ask an agent there)";
        let t = format!("{who} {rest}");
        return row(
            format!("tell your user: {t}. Then run: {run}"),
            format!("{yours} {rest}. Then run: {run}"),
            Some(t),
            None,
            Some(run),
        );
    }
    if l.join_fail {
        let a = "for a new invite link".to_string();
        let run = format!("{cmd} join <link> <folder>");
        return row(
            format!("ask your user {a}, then run: {run}"),
            format!("get a new invite link, then run: {run}"),
            None,
            Some(a),
            Some(run),
        );
    }
    if l.workspace_todo {
        let cwd = std::env::current_dir().unwrap_or_default();
        let home = smurg_daemon::util::home_dir();
        let q = if home.is_some_and(|h| h == cwd) {
            "\"Do you have a smurg invite link? Without one I create a workspace. Which folder is the project in?\"".to_string()
        } else {
            format!(
                "\"Do you have a smurg invite link? Without one I create a workspace in {}.\"",
                render::l(&cwd.to_string_lossy())
            )
        };
        let run = format!("{cmd} join <link> <folder>   or: {cmd} workspace create <folder>");
        return row(
            format!("ask your user: {q} Then run: {run}"),
            format!(
                "choose a workspace: {cmd} join <link> <folder>, or {cmd} workspace create <folder>; then run: {cmd} setup"
            ),
            None,
            Some(q),
            Some(run),
        );
    }
    if l.agent_several {
        let a = format!("which workspace this {label} is for");
        let run = format!("{cmd} setup --workspace <id>");
        return row(
            format!("ask your user {a}, then run: {run}"),
            format!("choose the workspace of this {label}, then run: {run}"),
            None,
            Some(a),
            Some(run),
        );
    }
    if n.claude_fail {
        let t = "install a coding agent (Claude Code, Codex or Antigravity) or put its command (claude, codex or agy) on PATH".to_string();
        return row(
            format!("tell your user: {t}; then run: {cmd} setup"),
            format!("{t}; then run: {cmd} setup"),
            Some(t),
            None,
            Some(format!("{cmd} setup")),
        );
    }
    if !n.plugin_fail.is_empty() {
        let names: Vec<&str> = n.plugin_fail.iter().map(|a| a.label()).collect();
        return tell_row(
            format!(
                "installing smurg's plugin for {} failed (the line{} above)",
                names.join(" and "),
                if names.len() > 1 { "s" } else { "" }
            ),
            Some(format!("{cmd} setup")),
        );
    }
    if l.wake_wait && l.agent.is_some_and(|a| a != AgentKind::Claude) {
        // Codex and Antigravity load a plugin only when they start (section 7b).
        let agent = l.agent.unwrap_or(AgentKind::Codex);
        let (name, resume, trust) = match agent {
            AgentKind::Codex => (
                "Codex",
                " (codex resume continues this conversation)",
                "; at that start Codex asks about hooks: choose \"Trust all and continue\"",
            ),
            _ => ("Antigravity", "", ""),
        };
        let again = format!(
            "If this line stays after that, run: {cmd} plugin install --agent {}, then start {name} again.",
            agent.as_str()
        );
        let t =
            format!("quit this {name} and start it again{resume}, so that it loads smurg's plugin{trust}");
        let run = format!("{cmd} setup");
        return row(
            format!("tell your user: {t}. Then run: {run}. {again}"),
            format!("start each {name} that is open again, so that it loads smurg's plugin{trust}. {again}"),
            Some(t),
            None,
            Some(run),
        );
    }
    if l.wake_wait {
        // The plugin is marked installed but Claude Code does not load it (it was removed there):
        // installing it again brings it back.
        let again = format!(
            "If /reload-plugins was already done and this line stays, run: {cmd} plugin install, then /reload-plugins again."
        );
        let t =
            "type /reload-plugins here once (or start a new Claude Code), so that smurg can wake this one"
                .to_string();
        let run = format!("{cmd} setup");
        return row(
            format!("tell your user: {t}. Then run: {run}. {again}"),
            format!("{RELOAD_FOR_PERSON}. {again}"),
            Some(t),
            None,
            Some(run),
        );
    }
    if l.wake_note {
        return run_row(format!("{cmd} setup"));
    }
    if let Some((machine, member, item)) = &l.machine_join {
        let a = format!("whether to let {machine} ({member}) in");
        let run = format!("{cmd} inbox answer {item} allow");
        return row(
            format!("ask your user {a}; only if they say yes, run: {run}"),
            format!("{machine} ({member}) asks to be let in; only if you want that, run: {run}"),
            None,
            Some(a),
            Some(run),
        );
    }
    // The generic row is for an agent step that failed (and, so that `ready` is never claimed
    // wrongly, for a state no row above names).
    if l.agent_fail || !n.ready {
        let t = "what the lines above say".to_string();
        return row(
            format!("tell your user {t}; then run: {cmd} setup"),
            format!("see the lines above; then run: {cmd} setup"),
            Some(t),
            None,
            Some(format!("{cmd} setup")),
        );
    }
    let t = match &l.address {
        Some(a) => format!(
            "that smurg is set up, and that this {label} is the agent {}",
            render::l(a)
        ),
        None => "that smurg is set up".to_string(),
    };
    // A person who just installed the plugin is told what to do in the agents that are open.
    let mut todo: Vec<String> = Vec::new();
    if n.plugin_done.contains(&AgentKind::Claude) {
        todo.push(RELOAD_FOR_PERSON.to_string());
    }
    let others: Vec<&str> = n
        .plugin_done
        .iter()
        .filter(|a| **a != AgentKind::Claude)
        .map(|a| a.label())
        .collect();
    if !others.is_empty() {
        todo.push(format!(
            "a {} that is open loads smurg's plugin at its next start",
            others.join(" or ")
        ));
    }
    let person = if todo.is_empty() {
        "smurg is set up.".to_string()
    } else {
        format!("smurg is set up; {}.", todo.join("; "))
    };
    row(format!("ready: tell your user {t}."), person, Some(t), None, None)
}

/// True when the `smurg` found on `PATH` runs this smurg: it is this executable, or the plugin's
/// `bin/smurg`, a script that runs it (Claude Code puts a loaded plugin's `bin/` on the Bash tool's
/// `PATH`).
fn runs_this_smurg(found: &Path, exe: &Path, exe_c: &Path) -> bool {
    use std::io::Read;
    if smurg_daemon::os::canonicalize(found).is_ok_and(|p| p == exe_c) {
        return true;
    }
    let mut text = String::new();
    if std::fs::File::open(found)
        .and_then(|f| f.take(4096).read_to_string(&mut text))
        .is_err()
    {
        return false;
    }
    [exe, exe_c]
        .iter()
        .any(|e| text == smurg_daemon::plugin::bin_script(&e.to_string_lossy()))
}

/// The first executable `name` on `PATH`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let absolute: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
    let path = std::env::join_paths(absolute).ok()?;
    smurg_daemon::os::find_program_here(name, &path.to_string_lossy())
}

// The stand-in programs of these tests are shell scripts.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in `claude`: a shell script in a temp folder.
    fn script(dir: &Path, body: &str) -> String {
        let p = dir.join("claude");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// A start that missed its time ends its own child: with `SIGTERM`, and with `SIGKILL` when the
    /// child ignores that; either way it is gone and waited for.
    #[test]
    fn a_start_that_missed_its_time_ends_its_child() {
        for (script, grace) in [
            ("exec sleep 30", Duration::from_secs(5)),
            ("trap '' TERM; exec sleep 30", Duration::from_millis(300)),
        ] {
            let mut child = Command::new("sh").args(["-c", script]).spawn().unwrap();
            let pid = child.id();
            std::thread::sleep(Duration::from_millis(200));
            let t0 = Instant::now();
            end_child(&mut child, grace);
            assert!(
                t0.elapsed() < Duration::from_secs(4),
                "{script}: {:?}",
                t0.elapsed()
            );
            assert!(!pid_alive(pid), "{script}");
        }
    }

    /// Every row of the `Next:` table has a text for a person in their own terminal: the same facts
    /// and commands, never "tell your user" or "ask your user".
    #[test]
    fn every_next_row_speaks_to_a_person_too() {
        let base = NextIn {
            cmd: "smurg",
            daemon_fail: false,
            no_answer: None,
            older: Older::No,
            claude_fail: false,
            plugin_fail: &[],
            plugin_done: &[],
            later: &Later::default(),
            ready: true,
        };
        let with = |later: Later| -> (String, String) {
            let n = next_step(&NextIn {
                later: &later,
                ready: false,
                ..base
            });
            (n.text, n.person)
        };
        let mut rows: Vec<(String, String)> = Vec::new();
        for (no_answer, daemon_fail, older) in [
            (Some(Some(42)), true, Older::No),
            (Some(None), true, Older::No),
            (None, true, Older::No),
            (None, false, Older::Api),
            (None, false, Older::RefusedRegistered),
            (None, false, Older::RefusedInSession),
        ] {
            let n = next_step(&NextIn {
                no_answer,
                daemon_fail,
                older,
                ..base
            });
            rows.push((n.text, n.person));
        }
        let n = next_step(&NextIn {
            claude_fail: true,
            ready: false,
            ..base
        });
        rows.push((n.text, n.person));
        let n = next_step(&NextIn {
            plugin_fail: &[AgentKind::Claude],
            ready: false,
            ..base
        });
        rows.push((n.text, n.person));
        let login = with(Later {
            login_wait: Some(("https://r/device".into(), "ABCD-1234".into())),
            ..Later::default()
        });
        assert_eq!(
            login.1,
            "open https://r/device and confirm the code ABCD-1234, then run: smurg setup --wait"
        );
        rows.push(login);
        rows.push(with(Later {
            login_fail: true,
            ..Later::default()
        }));
        rows.push(with(Later {
            login_later: true,
            ..Later::default()
        }));
        rows.push(with(Later {
            join_wait: Some(("proj".into(), Some("a-box".into()))),
            ..Later::default()
        }));
        let nobody = with(Later {
            join_wait: Some(("proj".into(), None)),
            no_owner_online: true,
            ..Later::default()
        });
        assert_eq!(
            nobody.0,
            "tell your user: no computer of the workspace's owner is online now; smurg keeps trying. Then run: smurg setup --wait"
        );
        rows.push(nobody);
        rows.push(with(Later {
            join_fail: true,
            ..Later::default()
        }));
        let ws = with(Later {
            workspace_todo: true,
            ..Later::default()
        });
        assert_eq!(
            ws.1,
            "choose a workspace: smurg join <link> <folder>, or smurg workspace create <folder>; then run: smurg setup"
        );
        rows.push(ws);
        rows.push(with(Later {
            agent_several: true,
            ..Later::default()
        }));
        let reload = with(Later {
            wake_wait: true,
            ..Later::default()
        });
        assert_eq!(
            reload.0,
            "tell your user: type /reload-plugins here once (or start a new Claude Code), so that smurg can wake this one. Then run: smurg setup. If /reload-plugins was already done and this line stays, run: smurg plugin install, then /reload-plugins again."
        );
        assert_eq!(
            reload.1,
            "in each Claude Code that is open, type /reload-plugins (or start a new one); a Claude Code opened in a workspace folder becomes an agent by itself. If /reload-plugins was already done and this line stays, run: smurg plugin install, then /reload-plugins again."
        );
        rows.push(reload);
        rows.push(with(Later {
            wake_note: true,
            ..Later::default()
        }));
        rows.push(with(Later {
            machine_join: Some(("b-box".into(), "Bo".into(), "i_0123456789abcdef".into())),
            ..Later::default()
        }));
        rows.push(with(Later {
            agent_fail: true,
            ..Later::default()
        }));
        let ready = next_step(&base);
        assert_eq!(ready.person, "smurg is set up.");
        rows.push((ready.text, ready.person));
        let ready = next_step(&NextIn {
            plugin_done: &[AgentKind::Claude],
            ..base
        });
        assert!(
            ready
                .person
                .starts_with("smurg is set up; in each Claude Code that is open")
        );
        rows.push((ready.text, ready.person));
        assert_eq!(rows.len(), 22);
        for (agent, person) in &rows {
            assert!(!person.is_empty(), "{agent}");
            for w in ["tell your user", "ask your user", "your user"] {
                assert!(!person.contains(w), "{person}");
            }
            // The commands the agent's text runs are in the person's text too (a person has no
            // Claude Code of this run to check again after /reload-plugins).
            let runs = match agent.split_once("run: ") {
                Some((_, r)) if !person.starts_with("in each Claude Code") => r,
                _ => "",
            };
            for cmd in runs.split("smurg ").skip(1) {
                let word = cmd.split([' ', ',', '.', ';', '"']).next().unwrap();
                assert!(person.contains(&format!("smurg {word}")), "{agent} / {person}");
            }
        }
    }

    /// Section 7b: the `Next:` rows name the agent that runs setup, and say for Codex and Antigravity
    /// that they load the plugin when they start (Codex also its hooks question); a person who
    /// installed for several agents is told what each needs.
    #[test]
    fn next_rows_name_the_agent() {
        let base = NextIn {
            cmd: "smurg",
            daemon_fail: false,
            no_answer: None,
            older: Older::No,
            claude_fail: false,
            plugin_fail: &[],
            plugin_done: &[],
            later: &Later::default(),
            ready: false,
        };
        let codex = Later {
            wake_wait: true,
            agent: Some(AgentKind::Codex),
            ..Later::default()
        };
        let n = next_step(&NextIn {
            later: &codex,
            ..base
        });
        assert_eq!(
            n.text,
            "tell your user: quit this Codex and start it again (codex resume continues this conversation), so that it loads smurg's plugin; at that start Codex asks about hooks: choose \"Trust all and continue\". Then run: smurg setup. If this line stays after that, run: smurg plugin install --agent codex, then start Codex again."
        );
        assert!(!n.person.contains("your user"), "{}", n.person);
        let agy = Later {
            wake_wait: true,
            agent: Some(AgentKind::Antigravity),
            ..Later::default()
        };
        let n = next_step(&NextIn { later: &agy, ..base });
        assert!(
            n.text.starts_with("tell your user: quit this Antigravity and start it again, so that it loads smurg's plugin. Then run: smurg setup."),
            "{}",
            n.text
        );
        assert!(!n.text.contains("reload"), "{}", n.text);
        let several = Later {
            agent_several: true,
            agent: Some(AgentKind::Codex),
            ..Later::default()
        };
        assert_eq!(
            next_step(&NextIn {
                later: &several,
                ..base
            })
            .text,
            "ask your user which workspace this Codex is for, then run: smurg setup --workspace <id>"
        );
        let ready = Later {
            address: Some("box/codex-1".into()),
            agent: Some(AgentKind::Codex),
            ..Later::default()
        };
        let n = next_step(&NextIn {
            later: &ready,
            ready: true,
            plugin_done: &[AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity],
            ..base
        });
        assert_eq!(
            n.text,
            "ready: tell your user that smurg is set up, and that this Codex is the agent box/codex-1."
        );
        assert_eq!(
            n.person,
            format!(
                "smurg is set up; {RELOAD_FOR_PERSON}; a Codex or Antigravity that is open loads smurg's plugin at its next start."
            )
        );
        let n = next_step(&NextIn {
            plugin_fail: &[AgentKind::Codex, AgentKind::Antigravity],
            ..base
        });
        assert_eq!(
            n.text,
            "tell your user: installing smurg's plugin for Codex and Antigravity failed (the lines above). Then run: smurg setup"
        );
        let n = next_step(&NextIn {
            claude_fail: true,
            ..base
        });
        assert_eq!(
            n.text,
            "tell your user: install a coding agent (Claude Code, Codex or Antigravity) or put its command (claude, codex or agy) on PATH; then run: smurg setup"
        );
        // The plugin lines: the hooks question only for Codex, /reload-plugins only for Claude Code.
        assert!(installed_line(AgentKind::Codex, false).contains("\"Trust all and continue\""));
        assert!(!installed_line(AgentKind::Antigravity, true).contains("Trust"));
        assert!(installed_line(AgentKind::Claude, true).contains("/reload-plugins"));
        assert_eq!(
            installed_line(AgentKind::Claude, false),
            "installed for Claude Code (user scope)"
        );
    }

    /// A start reads its child's lines through its own open log, also after another start moved the
    /// log aside and a new, shorter one took its place.
    #[test]
    fn the_childs_lines_are_read_from_the_open_log() {
        use std::io::Write;
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("daemon.log");
        std::fs::write(&log, "an old line that is long enough\n").unwrap();
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(&log)
            .unwrap();
        let from = f.metadata().unwrap().len();
        std::fs::rename(&log, t.path().join("daemon.log.1")).unwrap();
        std::fs::write(&log, "new\n").unwrap();
        writeln!(f, "error: {ANOTHER_DAEMON}").unwrap();
        let text = log_since(&f, from);
        assert_eq!(text, format!("error: {ANOTHER_DAEMON}\n"));
    }

    /// `--wait` keeps the whole run under the budget, and its second round starts no login when less
    /// than 30 s are left.
    #[test]
    fn the_wait_stays_in_the_budget() {
        assert_eq!(wait_budget(90, Duration::from_secs(0)), 90);
        assert_eq!(wait_budget(500, Duration::from_secs(0)), 109);
        assert_eq!(wait_budget(90, Duration::from_secs(30)), 79);
        assert_eq!(wait_budget(90, Duration::from_secs(108)), 1);
        assert_eq!(wait_budget(90, Duration::from_secs(200)), 0);
        assert!(second_round_may_login(Duration::from_secs(80)));
        assert!(!second_round_may_login(Duration::from_secs(81)));
    }

    /// A login that could not be started (no code) has its own `Next:` row, before the workspace's;
    /// the generic row is left for an agent step that failed.
    #[test]
    fn a_login_that_could_not_start_has_its_own_next_row() {
        let later = Later {
            login_fail: true,
            workspace_todo: true,
            ..Later::default()
        };
        let n = next_step(&NextIn {
            cmd: "smurg",
            daemon_fail: false,
            no_answer: None,
            older: Older::No,
            claude_fail: false,
            plugin_fail: &[],
            plugin_done: &[],
            later: &later,
            ready: false,
        });
        assert_eq!(
            n.text,
            "tell your user: smurg could not start the login (the line above). Then run: smurg setup"
        );
        let later = Later {
            agent_fail: true,
            ..Later::default()
        };
        let n = next_step(&NextIn {
            cmd: "/x/smurg",
            daemon_fail: false,
            no_answer: None,
            older: Older::No,
            claude_fail: false,
            plugin_fail: &[],
            plugin_done: &[],
            later: &later,
            ready: false,
        });
        assert_eq!(
            n.text,
            "tell your user what the lines above say; then run: /x/smurg setup"
        );
    }

    /// Checks that end with an error (the daemon stopped answering between two steps) give a report
    /// all the same: the step fails with the error, the later ones are not checked, and `Next:` has
    /// its row.
    #[test]
    fn checks_that_end_with_an_error_still_report() {
        let gone = CliError::new(ErrorCode::Unavailable, "the daemon closed the connection");
        let mut l = Later {
            at: "agent",
            steps: vec![step("login", "ok", "Sam")],
            ..Later::default()
        };
        l.failed(&gone);
        let lines: Vec<String> = l
            .steps
            .iter()
            .map(|s| format!("{} {}: {}", s.state, s.step, s.detail))
            .collect();
        assert_eq!(
            lines,
            vec![
                "ok login: Sam",
                "fail agent: the daemon closed the connection",
                "skip wake: not checked (a step above failed)",
            ]
        );
        let next = |l: &Later| {
            next_step(&NextIn {
                cmd: "smurg",
                daemon_fail: false,
                no_answer: None,
                older: Older::No,
                claude_fail: false,
                plugin_fail: &[],
                plugin_done: &[],
                later: l,
                ready: false,
            })
            .text
        };
        assert_eq!(
            next(&l),
            "tell your user what the lines above say; then run: smurg setup"
        );

        // At the login (the `status` after a `login.start` that worked): the login started, so not
        // the row of a login that could not start.
        let mut l = Later {
            at: "login",
            ..Later::default()
        };
        l.failed(&gone);
        assert_eq!(l.steps.len(), 4);
        assert_eq!(l.steps[0].state, "fail");
        assert!(l.steps[1..].iter().all(|s| s.state == "skip"));
        assert!(!l.login_fail);
        assert_eq!(
            next(&l),
            "tell your user what the lines above say; then run: smurg setup"
        );

        // A second round that may not start a login: run setup again.
        let l = Later {
            login_later: true,
            workspace_todo: true,
            steps: vec![step(
                "login",
                "todo",
                "not logged in (the next smurg setup starts a login)",
            )],
            ..Later::default()
        };
        assert_eq!(next(&l), "run: smurg setup");
    }

    /// `ready` is no while this run registered the Claude Code (`note wake`): the next run says
    /// whether smurg can wake it, and the `Next:` line asks for it.
    #[test]
    fn a_wake_left_for_the_next_run_is_not_ready() {
        let ok = vec![step("agent", "done", "box/claude-1"), step("default", "ok", "x")];
        assert!(is_ready(false, &ok));
        assert!(!is_ready(true, &ok));
        let mut noted = ok.clone();
        noted.push(step("wake", "note", "checked on the next smurg setup"));
        assert!(!is_ready(false, &noted));
        // A `note` of another step (a folder without git) does not count.
        let mut other = ok.clone();
        other.push(step(
            "workspace",
            "note",
            "p (w_1) in /p (not a git repository: …)",
        ));
        other.push(step("wake", "ok", "smurg can wake this Claude Code"));
        assert!(is_ready(false, &other));
        let later = Later {
            wake_note: true,
            ..Later::default()
        };
        let n = next_step(&NextIn {
            cmd: "smurg",
            daemon_fail: false,
            no_answer: None,
            older: Older::No,
            claude_fail: false,
            plugin_fail: &[],
            plugin_done: &[],
            later: &later,
            ready: false,
        });
        assert_eq!(n.text, "run: smurg setup");
    }

    /// An older daemon that refused `status` to a registered Claude Code refuses it `stop` too: the
    /// `Next:` line leaves the workspace first; in a session that daemon started, the user stops it.
    #[test]
    fn an_older_daemon_that_refuses_the_owner_token_is_stopped_after_leave() {
        let later = Later::default();
        let next = |older| {
            next_step(&NextIn {
                cmd: "smurg",
                daemon_fail: false,
                no_answer: None,
                older,
                claude_fail: false,
                plugin_fail: &[],
                plugin_done: &[],
                later: &later,
                ready: false,
            })
        };
        let n = next(Older::Api);
        assert_eq!(
            n.text,
            "ask your user whether to restart smurg's daemon (the sessions smurg started end). Only if they say yes, run: smurg stop, then smurg setup"
        );
        let n = next(Older::RefusedRegistered);
        assert_eq!(
            n.text,
            "ask your user whether to restart smurg's daemon (the sessions smurg started end). Only if they say yes, run: smurg session leave, then smurg stop, then smurg setup"
        );
        let n = next(Older::RefusedInSession);
        assert!(n.text.starts_with("tell your user: smurg's daemon runs an older smurg, which refuses smurg stop in this session."), "{}", n.text);
        assert!(
            n.text.contains("\"smurg stop\" in a terminal of their own"),
            "{}",
            n.text
        );
        assert_eq!(n.run, None);
    }

    /// The plugin's `bin/smurg` on `PATH` runs this smurg: step 1 says `ok` for it, not for another
    /// script or program.
    #[test]
    fn the_plugins_bin_smurg_runs_this_smurg() {
        let tmp = tempfile::Builder::new().prefix("rs").tempdir_in("/tmp").unwrap();
        let exe = tmp.path().join("real-smurg");
        std::fs::write(&exe, "binary").unwrap();
        let exe_c = smurg_daemon::os::canonicalize(&exe).unwrap();
        let wrapper = tmp.path().join("smurg");
        std::fs::write(
            &wrapper,
            smurg_daemon::plugin::bin_script(&exe_c.to_string_lossy()),
        )
        .unwrap();
        assert!(runs_this_smurg(&exe, &exe, &exe_c));
        assert!(runs_this_smurg(&wrapper, &exe, &exe_c));
        std::fs::write(&wrapper, smurg_daemon::plugin::bin_script("/elsewhere/smurg")).unwrap();
        assert!(!runs_this_smurg(&wrapper, &exe, &exe_c));
        std::fs::write(
            &wrapper,
            format!(
                "{}echo more\n",
                smurg_daemon::plugin::bin_script(&exe_c.to_string_lossy())
            ),
        )
        .unwrap();
        assert!(!runs_this_smurg(&wrapper, &exe, &exe_c));
        assert!(!runs_this_smurg(&tmp.path().join("missing"), &exe, &exe_c));
    }

    /// A process the command leaves behind with its stdout and stderr does not hold the call up:
    /// the call ends soon after the command, with the command's own output.
    #[test]
    fn a_process_left_behind_does_not_hold_the_call() {
        let tmp = tempfile::Builder::new().prefix("rc").tempdir_in("/tmp").unwrap();
        let claude = script(tmp.path(), "echo installed\necho note >&2\nsleep 8 &\nexit 0");
        let t0 = Instant::now();
        let (ok, lines) = run_claude_for(&claude, &["plugin", "install"], Duration::from_secs(20)).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
        assert!(ok);
        assert_eq!(lines, vec!["installed".to_string(), "note".to_string()]);
    }

    /// A program whose file is still open for writing for a moment (`Text file busy`) runs once
    /// the file is closed, instead of failing the call. Linux refuses to run such a file; macOS
    /// runs it, so there only the outcome is checked.
    #[test]
    fn a_program_still_open_for_writing_runs_once_it_is_closed() {
        let tmp = tempfile::Builder::new().prefix("rb").tempdir_in("/tmp").unwrap();
        let claude = script(tmp.path(), "echo ran");
        let held = std::fs::OpenOptions::new().write(true).open(&claude).unwrap();
        // While it is held, the program cannot run (on Linux).
        if cfg!(target_os = "linux") {
            let busy = Command::new(&claude).output().unwrap_err();
            assert_eq!(
                busy.raw_os_error(),
                Some(rustix::io::Errno::TXTBSY.raw_os_error())
            );
        }
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        let (ok, lines) = run_claude_for(&claude, &["plugin", "install"], Duration::from_secs(5)).unwrap();
        closer.join().unwrap();
        assert!(ok);
        assert_eq!(lines, vec!["ran".to_string()]);
    }

    /// A command that does not end is killed at the limit with what it left behind, and the call
    /// ends soon after.
    #[test]
    fn a_command_that_does_not_end_is_killed_at_the_limit() {
        let tmp = tempfile::Builder::new().prefix("rc").tempdir_in("/tmp").unwrap();
        let pidfile = tmp.path().join("pid");
        let claude = script(
            tmp.path(),
            &format!(
                "echo started\nsleep 30 &\necho $! > {}\nsleep 30",
                pidfile.display()
            ),
        );
        let t0 = Instant::now();
        let (ok, lines) = run_claude_for(&claude, &["plugin", "install"], Duration::from_secs(1)).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        assert!(!ok);
        assert_eq!(lines[0], "started");
        assert!(lines.last().unwrap().contains("did not end in 1 s"), "{lines:?}");
        // The process it left behind is gone with its group.
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while pid_alive(pid as u32) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!pid_alive(pid as u32));
    }
}
