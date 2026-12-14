//! A blocking client of the daemon's local API (the CLI needs no async runtime except for `smurg
//! daemon`).

use smurg_daemon::local::Stream;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{SessionId, WorkspaceId};
use smurg_proto::local::{
    Auth, ExternalLink, LocalOp, OpAuth, Request, RequestId, ServerMessage, SessionMeParams, SessionMeResult,
    Standing, StatusParams, StatusResult, agent_link_name,
};
use smurg_proto::types::AgentKind;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// An error the CLI prints as `error: <code>: <message>` and exits with.
#[derive(Debug)]
pub struct CliError {
    /// The code.
    pub code: ErrorCode,
    /// The message.
    pub message: String,
}

impl CliError {
    /// An error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CliError {
            code,
            message: message.into(),
        }
    }

    /// The exit code: 3 when the daemon is not running, 1 otherwise.
    pub fn exit_code(&self) -> i32 {
        if self.code == ErrorCode::DaemonNotRunning {
            3
        } else {
            1
        }
    }

    /// The daemon does not answer.
    pub fn not_running() -> Self {
        CliError::new(
            ErrorCode::DaemonNotRunning,
            "the smurg daemon is not running (start it with `smurg setup`, or `smurg daemon` in a terminal of its own)",
        )
    }

    /// The refusal of a people command in a session that works for another member (section 3 rule 5);
    /// the daemon gives the same text.
    pub fn member_only(op: &str) -> Self {
        CliError::new(
            ErrorCode::OwnerOnly,
            format!(
                "`{op}` is for the machine's owner and the owner's own agents: this session works for another member (a task from them, or a session they started)"
            ),
        )
    }
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::new(ErrorCode::Internal, e.to_string())
    }
}

/// The session smurg started that this process runs in, from `SMURG_SESSION` and
/// `SMURG_SESSION_TOKEN`.
pub fn started_session() -> Option<(SessionId, String)> {
    let s = std::env::var("SMURG_SESSION").ok().filter(|v| !v.is_empty())?;
    let t = std::env::var("SMURG_SESSION_TOKEN")
        .ok()
        .filter(|v| !v.is_empty())?;
    Some((s.parse().ok()?, t))
}

/// The process id of the Claude Code this process runs in: `CLAUDE_PID`, which Claude Code sets for
/// its tool commands and its hooks.
pub fn claude_pid() -> Option<u32> {
    std::env::var("CLAUDE_PID")
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|p| *p > 1)
}

/// The variable that holds the agent's own session id in the commands it runs (and, for
/// Antigravity, in its hooks too): Codex's thread id, Antigravity's conversation id (section 7b).
pub fn agent_session_var(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => None,
        AgentKind::Codex => Some("CODEX_THREAD_ID"),
        AgentKind::Antigravity => Some("ANTIGRAVITY_CONVERSATION_ID"),
    }
}

fn nonempty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The agent a process runs in: which, its process id, and its own session id when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProc {
    /// Which agent.
    pub kind: AgentKind,
    /// Its process id: the session ends when this process does.
    pub pid: u32,
    /// Its own session id (Codex's thread id, Antigravity's conversation id); `None` for Claude Code.
    pub session: Option<String>,
}

/// The agent this command runs in: a Claude Code (`CLAUDE_PID`), else a Codex (`CODEX_THREAD_ID`) or
/// an Antigravity (`ANTIGRAVITY_CONVERSATION_ID`) whose process is the nearest parent named like its
/// command ([`agent_process`]). `None` outside an agent, and for a Codex or Antigravity whose process
/// is not found.
pub fn current_agent() -> Option<AgentProc> {
    if let Some(pid) = claude_pid() {
        return Some(AgentProc {
            kind: AgentKind::Claude,
            pid,
            session: None,
        });
    }
    for kind in [AgentKind::Codex, AgentKind::Antigravity] {
        if let Some(id) = agent_session_var(kind).and_then(nonempty_var) {
            return Some(AgentProc {
                kind,
                pid: agent_process(kind, smurg_daemon::os::parent_id()?, None)?,
                session: Some(id),
            });
        }
    }
    None
}

/// How far up the process tree [`agent_parent`] looks.
const MAX_PARENTS: usize = 32;

/// The nearest process from `start` upwards (`start` included) whose name is the agent's command
/// (`codex`, `agy`; a name that starts with it and a `-` counts too, as the name of a platform build
/// does): Codex runs its hooks itself, Antigravity through a shell. Linux reads `/proc`, macOS asks
/// `ps -o ppid=,comm= -p <pid>`, Windows reads the system's process table.
pub fn agent_parent(agent: AgentKind, start: u32) -> Option<u32> {
    let command = agent.command();
    let mut pid = start;
    for _ in 0..MAX_PARENTS {
        if pid <= 1 {
            return None;
        }
        let (parent, name) = process_info(pid)?;
        if names_command(&name, command) {
            return Some(pid);
        }
        if parent == pid {
            return None;
        }
        pid = parent;
    }
    None
}

/// True when a process name is `command`: the name itself (of a path, its last part), or one that
/// starts with it and a `-` (the name of a platform build).
fn names_command(name: &str, command: &str) -> bool {
    let name = program_name(name, cfg!(windows));
    name == command || name.strip_prefix(command).is_some_and(|r| r.starts_with('-'))
}

/// The name of a program from a process name or a path: its last part. With `windows`, a `\\` parts
/// a path too, letter case does not count and the ending of a program file (`.exe`, `.cmd`, `.bat`,
/// `.com`) is left out.
fn program_name(name: &str, windows: bool) -> String {
    if !windows {
        return name.rsplit('/').next().unwrap_or_default().to_string();
    }
    let last = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    for ending in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stem) = last.strip_suffix(ending) {
            return stem.to_string();
        }
    }
    last
}

/// The process a registered agent is known by, from a hook or a command of it (`start`): its nearest
/// parent named like its command ([`agent_parent`]), and for a Codex that runs through Codex's shared
/// background server the Codex in a terminal that shows it ([`terminal_of`]). `None` when there is none.
pub fn agent_process(agent: AgentKind, start: u32, cwd: Option<&Path>) -> Option<u32> {
    terminal_of(agent, agent_parent(agent, start)?, cwd)
}

/// `pid` itself, unless it is Codex's shared background server (`codex app-server`). When such a
/// server runs, every Codex of the machine runs its conversations, hooks and tools in it: it is the
/// parent of all of them and outlives each. The session smurg keeps must end with the Codex its
/// person sees, so the process is then the Codex in a terminal whose folder is the conversation's
/// (`cwd`, else this process's): one that is no registered agent yet when there is one (the newest of
/// several), else the newest of them (it began another conversation). There is no certain way to tell
/// which terminal shows which conversation: with several in one folder the pick can be the wrong one
/// of them, and a conversation without a terminal in its folder (Codex's app, an editor) is not
/// registered. (Section 7b.)
pub fn terminal_of(agent: AgentKind, pid: u32, cwd: Option<&Path>) -> Option<u32> {
    if agent != AgentKind::Codex || !is_codex_server_process(pid) {
        return Some(pid);
    }
    let cwd = match cwd {
        Some(c) => c.to_path_buf(),
        None => std::env::current_dir().ok()?,
    };
    let cwd = smurg_daemon::os::canonicalize(&cwd).unwrap_or(cwd);
    let found = codex_terminals(&cwd);
    pick_terminal(&found, |pid| read_link(&format!("{pid}.json")).is_some())
}

/// True when the process `pid` is Codex's shared background server.
pub fn is_codex_server_process(pid: u32) -> bool {
    is_codex_server(&process_args(pid))
}

/// The process an Antigravity hook belongs to when no parent is named `agy`: the parent of the shell
/// that runs the hook (`parent`), or `parent` itself when it is no shell. The shell lives only as long
/// as the hook, so it is never the agent.
pub fn above_shell(parent: u32) -> Option<u32> {
    let pid = match process_info(parent) {
        Some((above, name))
            if matches!(
                program_name(&name, cfg!(windows)).trim_start_matches('-'),
                "sh" | "bash" | "zsh" | "dash" | "cmd" | "powershell" | "pwsh"
            ) =>
        {
            above
        }
        _ => parent,
    };
    Some(pid).filter(|p| *p > 1)
}

/// The subcommands of `codex` that are not a Codex in a terminal.
const CODEX_NOT_TERMINAL: [&str; 6] = [
    "app-server",
    "exec-server",
    "mcp-server",
    "remote-control",
    "queue",
    "exec",
];

/// The subcommand of a `codex` command line: the first argument after the program (the first
/// argument named `codex`, which a script's interpreter comes before) that is no option, when no
/// `--` comes before it. Only that place is looked at: on macOS the arguments are cut at white
/// space, so the words of a prompt are arguments too. (An option's value can be taken for it; then a
/// subcommand is not seen and the process counts as a Codex in a terminal.)
fn codex_subcommand(args: &[String]) -> Option<&str> {
    let program = args
        .iter()
        .position(|a| names_command(a, AgentKind::Codex.command()))
        .unwrap_or(0);
    for a in args.iter().skip(program + 1) {
        if a == "--" {
            return None;
        }
        if !a.starts_with('-') {
            return Some(a.as_str());
        }
    }
    None
}

/// True for the arguments of Codex's shared background server.
fn is_codex_server(args: &[String]) -> bool {
    codex_subcommand(args) == Some("app-server")
}

/// True for the arguments of a Codex in a terminal that can show a conversation of the shared
/// server: its subcommand is none of those that are something else, and it was not started with
/// `--no-daemon` (such a Codex runs its own conversations only; every Codex smurg starts is one).
fn is_codex_terminal(args: &[String]) -> bool {
    !codex_subcommand(args).is_some_and(|c| CODEX_NOT_TERMINAL.contains(&c))
        && !args
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| a == "--no-daemon")
}

/// The pick of [`terminal_of`] among `(pid, age)` (a smaller age is a newer process): the newest that
/// is not `claimed`, else the newest.
fn pick_terminal(found: &[(u32, u64)], claimed: impl Fn(u32) -> bool) -> Option<u32> {
    let newest = |list: &[&(u32, u64)]| {
        list.iter()
            .min_by_key(|(pid, age)| (*age, u32::MAX - *pid))
            .map(|(pid, _)| *pid)
    };
    let free: Vec<&(u32, u64)> = found.iter().filter(|(pid, _)| !claimed(*pid)).collect();
    newest(&free).or_else(|| newest(&found.iter().collect::<Vec<_>>()))
}

/// The Codex processes of this user in a terminal whose working folder is `cwd`, each with its age
/// (clock ticks since the machine started, subtracted from the most: a smaller age is newer).
#[cfg(target_os = "linux")]
fn codex_terminals(cwd: &Path) -> Vec<(u32, u64)> {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if e.metadata().map(|m| m.uid()).ok() != Some(me) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        if !names_command(
            stat.get(open + 1..close).unwrap_or_default(),
            AgentKind::Codex.command(),
        ) {
            continue;
        }
        if !is_codex_terminal(&process_args(pid)) {
            continue;
        }
        if std::fs::read_link(format!("/proc/{pid}/cwd")).ok().as_deref() != Some(cwd) {
            continue;
        }
        // Field 22 of `stat` is the start time; the fields after the name start at the third.
        let started: u64 = stat
            .get(close + 1..)
            .and_then(|r| r.split_whitespace().nth(19))
            .and_then(|t| t.parse().ok())
            .unwrap_or(0);
        out.push((pid, u64::MAX - started));
    }
    out
}

/// The Codex processes of this user in a terminal whose working folder is `cwd`, each with its age
/// in seconds. macOS has no `/proc`: `ps -x -o pid=,comm=` lists this user's processes,
/// `ps -o etime= -p` gives the age and `lsof -a -d cwd -p <pid> -Fn` the working folder.
#[cfg(all(unix, not(target_os = "linux")))]
fn codex_terminals(cwd: &Path) -> Vec<(u32, u64)> {
    let Some(list) = run_text("ps", &["-x", "-o", "pid=,comm="]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in list.lines() {
        let Some((pid, name)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        if !names_command(name.trim(), AgentKind::Codex.command()) || !is_codex_terminal(&process_args(pid)) {
            continue;
        }
        let folder = run_text("lsof", &["-a", "-d", "cwd", "-p", &pid.to_string(), "-Fn"])
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix('n').map(PathBuf::from)));
        let Some(folder) = folder else {
            continue;
        };
        if smurg_daemon::os::canonicalize(&folder).unwrap_or(folder) != cwd {
            continue;
        }
        let age = run_text("ps", &["-o", "etime=", "-p", &pid.to_string()])
            .and_then(|t| etime_seconds(t.trim()))
            .unwrap_or(u64::MAX);
        out.push((pid, age));
    }
    out
}

/// The Codex processes in a terminal whose working folder is `cwd`, each with its age in seconds,
/// from the process table of Windows (a process of another account shows no folder and so never
/// fits).
#[cfg(windows)]
fn codex_terminals(cwd: &Path) -> Vec<(u32, u64)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    smurg_daemon::os::table::rows(smurg_daemon::os::table::Detail::Everything)
        .into_iter()
        .filter(|r| names_command(&r.name, AgentKind::Codex.command()) && is_codex_terminal(&r.args))
        .filter(|r| {
            r.cwd
                .as_ref()
                .is_some_and(|f| smurg_daemon::os::canonicalize(f).unwrap_or_else(|_| f.clone()) == cwd)
        })
        .map(|r| (r.pid, now.saturating_sub(r.started)))
        .collect()
}

/// What a command printed, when it ran and ended well.
#[cfg(all(unix, not(target_os = "linux")))]
fn run_text(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The seconds of `ps`'s `etime` (`[[dd-]hh:]mm:ss`).
#[cfg_attr(any(target_os = "linux", windows), allow(dead_code))]
fn etime_seconds(t: &str) -> Option<u64> {
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, t),
    };
    let mut secs = 0u64;
    let parts: Vec<&str> = rest.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for p in parts {
        secs = secs * 60 + p.parse::<u64>().ok()?;
    }
    Some(days * 86_400 + secs)
}

/// The arguments of a process, its program first; empty when they cannot be read.
#[cfg(target_os = "linux")]
fn process_args(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| {
            b.split(|c| *c == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The arguments of a process, its program first (`ps -o args=`, cut at white space); empty when they
/// cannot be read.
#[cfg(all(unix, not(target_os = "linux")))]
fn process_args(pid: u32) -> Vec<String> {
    run_text("ps", &["-o", "args=", "-p", &pid.to_string()])
        .map(|t| t.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// The parent process id and the name of a process.
#[cfg(target_os = "linux")]
fn process_info(pid: u32) -> Option<(u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_string();
    let parent = stat.get(close + 1..)?.split_whitespace().nth(1)?.parse().ok()?;
    Some((parent, name))
}

/// The arguments of a process, its program first; empty when they cannot be read.
#[cfg(windows)]
fn process_args(pid: u32) -> Vec<String> {
    smurg_daemon::os::table::one(pid)
        .map(|r| r.args)
        .unwrap_or_default()
}

/// The parent process id and the name of a process. A process without a parent in the table is its
/// own parent here (the walk ends there).
#[cfg(windows)]
fn process_info(pid: u32) -> Option<(u32, String)> {
    let row = smurg_daemon::os::table::one(pid)?;
    Some((row.parent.unwrap_or(pid), row.name))
}

/// The parent process id and the name of a process.
#[cfg(all(unix, not(target_os = "linux")))]
fn process_info(pid: u32) -> Option<(u32, String)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    let (parent, name) = text.split_once(char::is_whitespace)?;
    Some((parent.trim().parse().ok()?, name.trim().to_string()))
}

/// The most bytes of a link file read.
const MAX_LINK: u64 = 4096;

/// The link file `run/external/<name>` the daemon wrote for a registered session.
pub fn read_link(name: &str) -> Option<ExternalLink> {
    use std::io::Read;
    let path = run_dir()
        .ok()?
        .join(smurg_proto::local::EXTERNAL_DIR_NAME)
        .join(name);
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_LINK)
        .read_to_end(&mut buf)
        .ok()?;
    serde_json::from_slice(&buf).ok()
}

/// The registered session of the agent this process runs in (`smurg session register`): the link file
/// the daemon wrote, `run/external/<CLAUDE_PID>.json` for a Claude Code; for a Codex or an
/// Antigravity `run/external/<agent>-<id>.json` by its own session id (`CODEX_THREAD_ID`,
/// `ANTIGRAVITY_CONVERSATION_ID`), else the `<pid>.json` of its nearest agent parent (a new
/// conversation the daemon has not heard of yet). `None` in a session smurg started, outside an
/// agent, and in an agent that is not registered.
pub fn registered_session() -> Option<ExternalLink> {
    if let Some(pid) = claude_pid() {
        return read_link(&format!("{pid}.json"));
    }
    for kind in [AgentKind::Codex, AgentKind::Antigravity] {
        if let Some(id) = agent_session_var(kind).and_then(nonempty_var) {
            if let Some(link) = agent_link_name(kind, &id).and_then(|n| read_link(&n)) {
                return Some(link);
            }
            let pid = agent_process(kind, smurg_daemon::os::parent_id()?, None)?;
            return read_link(&format!("{pid}.json"));
        }
    }
    None
}

/// The session this process acts as: the one smurg started it in, else the registered session of its
/// Claude Code.
pub fn session_env() -> Option<(SessionId, String)> {
    started_session().or_else(|| registered_session().map(|l| (l.session, l.token)))
}

/// The owner's auth: the token in `run/owner.token`, read wherever this process runs (section 3 rule 5:
/// the daemon refuses it from a process of a session that works for another member).
pub fn owner_auth() -> Result<Auth, CliError> {
    let path = run_dir()?.join(smurg_proto::local::OWNER_TOKEN_NAME);
    match std::fs::read_to_string(&path) {
        Ok(t) => Ok(Auth::Owner {
            owner: t.trim().to_string(),
        }),
        Err(_) => Err(CliError::not_running()),
    }
}

/// The workspace this process's session belongs to: `SMURG_WORKSPACE` in a session smurg started, else
/// the link file of a registered Claude Code. People commands use it when `--workspace` is left out.
pub fn own_workspace() -> Option<WorkspaceId> {
    if let Some(w) = std::env::var("SMURG_WORKSPACE").ok().and_then(|v| v.parse().ok()) {
        return Some(w);
    }
    registered_session().map(|l| l.workspace)
}

/// The state directory (`$SMURG_HOME` or `~/.smurg/node`).
pub fn state_dir() -> Result<PathBuf, CliError> {
    smurg_daemon::config::default_state_dir().map_err(CliError::from)
}

/// The socket: `$SMURG_SOCKET` (set in every session), else `<state>/run/daemon.sock`.
pub fn socket_path() -> Result<PathBuf, CliError> {
    if let Some(s) = std::env::var_os("SMURG_SOCKET").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(s));
    }
    Ok(smurg_daemon::StatePaths::new(state_dir()?).socket())
}

/// The daemon's `run/` folder: the folder of `$SMURG_SOCKET` when it is set (in every session), else
/// `<state>/run`.
pub fn run_dir() -> Result<PathBuf, CliError> {
    if let Some(s) = std::env::var_os("SMURG_SOCKET").filter(|v| !v.is_empty())
        && let Some(dir) = std::path::Path::new(&s).parent()
    {
        return Ok(dir.to_path_buf());
    }
    Ok(smurg_daemon::StatePaths::new(state_dir()?).run())
}

/// The state directory of the daemon this process talks to: the parent of [`run_dir`] when
/// `$SMURG_SOCKET` is set (in every session, which gets no `SMURG_HOME`), else [`state_dir`]. Local-only
/// commands that write into the state directory (`smurg plugin`) use it.
pub fn daemon_state_dir() -> Result<PathBuf, CliError> {
    if std::env::var_os("SMURG_SOCKET").is_some_and(|v| !v.is_empty())
        && let Some(root) = run_dir()?.parent()
    {
        return Ok(root.to_path_buf());
    }
    state_dir()
}

/// A random request id (`cli-<hex>`). Mail and task ids are derived from it, so a retry of the same
/// command must pass the same id with `--request-id`.
pub fn new_request_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    format!("cli-{}", hex::encode(b))
}

/// One connection to the daemon. The auth is picked per op: an owner-only op sends the owner token, an
/// op that any session may call sends the session's auth when this process acts as a session, else the
/// owner token.
pub struct Client {
    stream: Stream,
    reader: BufReader<Stream>,
    /// The session this process acts as.
    session: Option<(SessionId, String)>,
    /// The owner token, read when an op first needs it.
    owner: Option<Auth>,
    /// The one auth of a connection made with [`Client::connect_with`].
    fixed: Option<Auth>,
    /// The session's `session.me`, asked once before the first owner-only op (`None` inside: no
    /// session, or a stale link).
    me: Option<Option<SessionMeResult>>,
    /// The daemon's `status`, asked once by [`Client::require_api`].
    status: Option<StatusResult>,
    /// Set by [`Client::limit_calls`]: no call waits past this, and none longer than the duration.
    limit: Option<(Instant, Duration)>,
    next: u64,
}

impl Client {
    /// Connects as this process: the session it acts as (for the agent ops), and the owner token (for
    /// the people commands).
    pub fn connect() -> Result<Client, CliError> {
        let mut c = Client::open()?;
        c.session = session_env();
        Ok(c)
    }

    /// Connects with one auth for every op.
    pub fn connect_with(auth: Auth) -> Result<Client, CliError> {
        let mut c = Client::open()?;
        c.fixed = Some(auth);
        Ok(c)
    }

    fn open() -> Result<Client, CliError> {
        let path = socket_path()?;
        let stream = smurg_daemon::local::connect(&path).map_err(|_| CliError::not_running())?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Client {
            stream,
            reader,
            session: None,
            owner: None,
            fixed: None,
            me: None,
            status: None,
            limit: None,
            next: 1,
        })
    }

    /// The owner token (read once).
    pub fn owner_auth(&mut self) -> Result<Auth, CliError> {
        if let Some(Auth::Owner { owner }) = &self.fixed {
            return Ok(Auth::Owner { owner: owner.clone() });
        }
        if let Some(a) = &self.owner {
            return Ok(a.clone());
        }
        let a = owner_auth()?;
        self.owner = Some(a.clone());
        Ok(a)
    }

    fn session_auth(&self) -> Option<Auth> {
        self.session.as_ref().map(|(session, token)| Auth::Session {
            session: *session,
            token: token.clone(),
        })
    }

    /// The auth for an op: section 3 rule 5. Before the first owner-only op of a process that acts as
    /// a session, the session's standing is asked once: a `member` session is refused here (the daemon
    /// refuses it too); `owner`, no answer from an older daemon, or a stale link go on.
    fn auth_for<P: LocalOp>(&mut self) -> Result<Auth, CliError> {
        if let Some(a) = &self.fixed {
            return Ok(a.clone());
        }
        match P::AUTH {
            OpAuth::Any => match self.session_auth() {
                Some(a) => Ok(a),
                None => self.owner_auth(),
            },
            OpAuth::Owner => {
                if self.standing()? == Some(Standing::Member) {
                    return Err(CliError::member_only(P::OP));
                }
                self.owner_auth()
            }
        }
    }

    /// The standing of the session this process acts as (asked once); `None` without a session, from
    /// an older daemon, or for a session the daemon does not know.
    pub fn standing(&mut self) -> Result<Option<Standing>, CliError> {
        Ok(self.session_me()?.and_then(|m| m.standing))
    }

    /// `session.me` of the session this process acts as (asked once); `None` without a session or for
    /// a session the daemon does not know (a stale link).
    pub fn session_me(&mut self) -> Result<Option<SessionMeResult>, CliError> {
        if let Some(m) = &self.me {
            return Ok(m.clone());
        }
        let m = match self.session_auth() {
            None => None,
            Some(auth) => match self.call_as::<SessionMeParams>(auth, SessionMeParams {}) {
                Ok(me) => Some(me),
                Err(e) if e.code == ErrorCode::Unauthorized => None,
                Err(e) => return Err(e),
            },
        };
        self.me = Some(m.clone());
        Ok(m)
    }

    /// True when `e` is the `owner_only` of a daemon that runs an older smurg: such a daemon refuses a
    /// registered Claude Code the owner token, and its `session.me` answers without a standing (it
    /// cannot judge the standing). Any other refusal stands.
    pub fn refused_by_older(&mut self, e: &CliError) -> Result<bool, CliError> {
        if e.code != ErrorCode::OwnerOnly {
            return Ok(false);
        }
        Ok(self.session_me()?.is_some_and(|m| m.standing.is_none()))
    }

    /// Refuses when this process acts as a session that works for another member (the standing check
    /// of the local-only people commands, such as `smurg plugin install`).
    pub fn require_owner_standing(&mut self, what: &str) -> Result<(), CliError> {
        if self.standing()? == Some(Standing::Member) {
            return Err(CliError::member_only(what));
        }
        Ok(())
    }

    /// The daemon's local API number (`status.api`, asked once; a daemon of 0.8.3 answers none: 0).
    pub fn daemon_api(&mut self) -> Result<u32, CliError> {
        if self.status.is_none() {
            let st = self.call(StatusParams {})?;
            self.status = Some(st);
        }
        Ok(self.status.as_ref().map_or(0, |s| s.api))
    }

    /// `bad_request` when the daemon runs a smurg too old for what this command needs (its
    /// `status.api` is below `need`: [`smurg_proto::local::API_SETTINGS`] or
    /// [`smurg_proto::local::API_COMPUTERS`]). Asked once.
    pub fn require_api(&mut self, need: u32) -> Result<(), CliError> {
        self.daemon_api()?;
        if let Some(st) = &self.status
            && st.api < need
        {
            return Err(CliError::new(
                ErrorCode::BadRequest,
                format!(
                    "the running daemon is smurg {}: restart it (smurg stop, then smurg setup)",
                    st.version
                ),
            ));
        }
        Ok(())
    }

    /// Bounds every later call of this client: none waits longer than `each`, and none past `until`
    /// (a call made at `until` or later fails at once). A daemon that takes the connection and then
    /// does not answer gives the error `timeout` in time.
    pub fn limit_calls(&mut self, until: Instant, each: Duration) {
        self.limit = Some((until, each));
    }

    /// The limit set by [`Client::limit_calls`].
    pub fn call_limit(&self) -> Option<(Instant, Duration)> {
        self.limit
    }

    /// The read timeout of a call that asked for `asked`, within the limit of [`Client::limit_calls`].
    fn bounded(&self, asked: Duration) -> Result<Duration, CliError> {
        let Some((until, each)) = self.limit else {
            return Ok(asked);
        };
        match until.checked_duration_since(Instant::now()) {
            Some(left) if !left.is_zero() => Ok(asked.min(each).min(left)),
            _ => Err(CliError::new(
                ErrorCode::Timeout,
                "the daemon did not answer in time",
            )),
        }
    }

    /// Sends a request with a fresh numeric id and waits for its response (events are skipped).
    pub fn call<P: LocalOp>(&mut self, params: P) -> Result<P::Result, CliError> {
        let id = RequestId::Num(self.next);
        self.next += 1;
        self.call_id(id, params, Duration::from_secs(120))
    }

    /// Sends a request with a given id and read timeout.
    pub fn call_id<P: LocalOp>(
        &mut self,
        id: RequestId,
        params: P,
        timeout: Duration,
    ) -> Result<P::Result, CliError> {
        let auth = self.auth_for::<P>()?;
        self.call_raw(id, params, auth, timeout)
    }

    fn call_as<P: LocalOp>(&mut self, auth: Auth, params: P) -> Result<P::Result, CliError> {
        let id = RequestId::Num(self.next);
        self.next += 1;
        self.call_raw(id, params, auth, Duration::from_secs(120))
    }

    fn call_raw<P: LocalOp>(
        &mut self,
        id: RequestId,
        params: P,
        auth: Auth,
        timeout: Duration,
    ) -> Result<P::Result, CliError> {
        let timeout = self.bounded(timeout)?;
        // Set before the request goes out: macOS refuses an option on a socket whose other end has
        // closed (EINVAL), and a daemon that stops closes right after its answer.
        self.stream.set_read_timeout(Some(timeout))?;
        self.write(Request::new(id.clone(), params, auth))?;
        loop {
            let msg = self.read_message()?;
            if let ServerMessage::Response(r) = msg
                && r.id == id
            {
                return r.into_result().map_err(|e| CliError::new(e.code, e.message));
            }
        }
    }

    /// Writes a request without waiting.
    pub fn send<P: LocalOp>(&mut self, id: RequestId, params: P) -> Result<(), CliError> {
        let auth = self.auth_for::<P>()?;
        self.write(Request::new(id, params, auth))
    }

    fn write(&mut self, req: Request) -> Result<(), CliError> {
        let line = req
            .to_line()
            .map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
        self.stream
            .write_all(line.as_bytes())
            .map_err(|_| CliError::not_running())
    }

    /// Reads the next response or event.
    pub fn read_message(&mut self) -> Result<ServerMessage, CliError> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err(CliError::new(
                ErrorCode::Unavailable,
                "the daemon closed the connection",
            )),
            Ok(_) => {
                ServerMessage::from_line(&line).map_err(|e| CliError::new(ErrorCode::Decode, e.to_string()))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Err(CliError::new(
                    ErrorCode::Timeout,
                    "the daemon did not answer in time",
                ))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// A clone of the socket for a second thread (attach).
    pub fn try_clone_stream(&self) -> Result<Stream, CliError> {
        Ok(self.stream.try_clone()?)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_subcommand_of_a_codex_command_line() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert!(is_codex_server(&args(&[
            "/opt/codex",
            "app-server",
            "--listen",
            "unix://"
        ])));
        assert!(is_codex_server(&args(&["/bin/sh", "/opt/codex", "app-server"])));
        // A prompt's words are no subcommand (macOS cuts the arguments at white space).
        let prompt = args(&["codex", "fix", "the", "app-server", "crash", "in", "exec"]);
        assert!(!is_codex_server(&prompt));
        assert!(is_codex_terminal(&prompt));
        assert!(is_codex_terminal(&args(&["codex"])));
        assert!(is_codex_terminal(&args(&["codex", "resume", "--last"])));
        assert!(is_codex_terminal(&args(&["codex", "--", "exec"])));
        assert!(!is_codex_terminal(&args(&["codex", "exec", "do it"])));
        assert!(!is_codex_terminal(&args(&["codex", "queue", "--thread", "t"])));
        // A Codex without the shared server shows none of its conversations.
        assert!(!is_codex_terminal(&args(&[
            "codex",
            "--no-daemon",
            "--",
            "fix it"
        ])));
        assert!(is_codex_terminal(&args(&["codex", "--", "--no-daemon"])));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_codex_under_the_shared_server_is_the_one_in_a_terminal_of_the_folder() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("codex");
        // The stand-in waits on its input, which the shell reads itself: a `sleep` would be a child
        // that is a copy of the script, with its name and its folder, until it runs `sleep`, and
        // would be counted as one more Codex in that moment.
        std::fs::write(&script, "#!/bin/sh\nread _\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let folder = smurg_daemon::os::canonicalize(dir.path()).unwrap().join("work");
        let other = smurg_daemon::os::canonicalize(dir.path()).unwrap().join("other");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let run = |args: &[&str], cwd: &Path| {
            std::process::Command::new(&script)
                .args(args)
                .current_dir(cwd)
                // Open for as long as the test holds the child: the script ends with it.
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        };
        let mut server = run(&["app-server", "--listen", "unix://"], &other);
        let mut first = run(&[], &folder);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let mut second = run(&["resume", "--last"], &folder);
        let mut exec = run(&["exec", "do it"], &folder);
        // Each is a shell that runs the script: wait until it is named after it.
        for pid in [server.id(), first.id(), second.id(), exec.id()] {
            for _ in 0..100 {
                if process_info(pid).is_some_and(|(_, n)| n == "codex") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        assert!(is_codex_server(&process_args(server.id())));
        assert!(!is_codex_server(&process_args(first.id())));
        let mut found: Vec<u32> = codex_terminals(&folder).iter().map(|(p, _)| *p).collect();
        found.sort_unstable();
        let mut want = vec![first.id(), second.id()];
        want.sort_unstable();
        assert_eq!(found, want, "the server and `codex exec` are no terminal");
        assert_eq!(codex_terminals(&other), Vec::new());
        // The newest that is no agent yet; when each is one, the newest.
        let found = codex_terminals(&folder);
        assert_eq!(pick_terminal(&found, |_| false), Some(second.id()));
        assert_eq!(pick_terminal(&found, |p| p == second.id()), Some(first.id()));
        assert_eq!(pick_terminal(&found, |_| true), Some(second.id()));
        assert_eq!(pick_terminal(&[], |_| false), None);
        // A Codex that is not the server is itself; another agent's process too.
        assert_eq!(
            terminal_of(AgentKind::Codex, first.id(), Some(&other)),
            Some(first.id())
        );
        assert_eq!(
            terminal_of(AgentKind::Antigravity, server.id(), Some(&folder)),
            Some(server.id())
        );
        assert_eq!(terminal_of(AgentKind::Codex, server.id(), Some(&other)), None);
        for c in [&mut server, &mut first, &mut second, &mut exec] {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    #[test]
    fn a_program_name_of_windows_has_no_folder_no_ending_and_no_capitals() {
        assert_eq!(program_name("/usr/local/bin/codex", false), "codex");
        assert_eq!(program_name("Codex.EXE", false), "Codex.EXE");
        assert_eq!(program_name("C:\\Tools\\Codex.EXE", true), "codex");
        assert_eq!(program_name("C:/Tools/agy.cmd", true), "agy");
        assert_eq!(
            program_name("codex-x86_64-pc-windows-msvc.exe", true),
            "codex-x86_64-pc-windows-msvc"
        );
        assert_eq!(program_name("bash.exe", true), "bash");
        assert_eq!(program_name("node", true), "node");
    }

    #[test]
    fn the_age_of_a_process_as_ps_prints_it() {
        assert_eq!(etime_seconds("00:07"), Some(7));
        assert_eq!(etime_seconds("12:34"), Some(754));
        assert_eq!(etime_seconds("01:02:03"), Some(3723));
        assert_eq!(etime_seconds("2-01:02:03"), Some(2 * 86_400 + 3723));
        assert_eq!(etime_seconds(""), None);
        assert_eq!(etime_seconds("x:y"), None);
    }

    /// The parent walk finds a process by the name it was started under, also a script's.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_agent_parent_is_found_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("codex");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Another test's fork can hold the new file open for writing for a moment (`Text file busy`):
        // try again until it is closed.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut child = loop {
            match std::process::Command::new(&script).spawn() {
                Ok(c) => break c,
                Err(e)
                    if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && std::time::Instant::now() < until =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => panic!("cannot start {}: {e}", script.display()),
            }
        };
        let pid = child.id();
        // The script runs `sleep` as its child: from the sleep up, the script is the Codex.
        let mut found = None;
        for _ in 0..50 {
            let kids =
                std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
            // The child is a copy of the script (and has its name) until it runs `sleep`.
            if let Some(k) = kids.split_whitespace().next().and_then(|k| k.parse::<u32>().ok())
                && std::fs::read_to_string(format!("/proc/{k}/comm")).is_ok_and(|c| c.trim() == "sleep")
            {
                found = Some(k);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let sleeper = found.unwrap();
        assert_eq!(agent_parent(AgentKind::Codex, sleeper), Some(pid));
        assert_eq!(agent_parent(AgentKind::Codex, pid), Some(pid));
        assert_eq!(agent_parent(AgentKind::Antigravity, sleeper), None);
        assert_eq!(agent_parent(AgentKind::Codex, std::process::id()), None);
        // Both are this test's own processes.
        smurg_daemon::os::kill(sleeper);
        let _ = child.kill();
        let _ = child.wait();
    }
}
