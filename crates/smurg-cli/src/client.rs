//! A blocking client of the daemon's local API (the CLI needs no async runtime except for `smurg
//! daemon`).

use smurg_proto::ErrorCode;
use smurg_proto::ids::{SessionId, WorkspaceId};
use smurg_proto::local::{
    Auth, ExternalLink, LocalOp, OpAuth, Request, RequestId, ServerMessage, SessionMeParams, SessionMeResult,
    Standing, StatusParams, StatusResult, agent_link_name,
};
use smurg_proto::types::AgentKind;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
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
/// command ([`agent_parent`]). `None` outside an agent, and for a Codex or Antigravity whose process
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
                pid: agent_parent(kind, std::os::unix::process::parent_id())?,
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
/// `ps -o ppid=,comm= -p <pid>`.
pub fn agent_parent(agent: AgentKind, start: u32) -> Option<u32> {
    let command = agent.command();
    let mut pid = start;
    for _ in 0..MAX_PARENTS {
        if pid <= 1 {
            return None;
        }
        let (parent, name) = process_info(pid)?;
        let name = name.rsplit('/').next().unwrap_or_default();
        if name == command || name.strip_prefix(command).is_some_and(|r| r.starts_with('-')) {
            return Some(pid);
        }
        if parent == pid {
            return None;
        }
        pid = parent;
    }
    None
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

/// The parent process id and the name of a process.
#[cfg(not(target_os = "linux"))]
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
            let pid = agent_parent(kind, std::os::unix::process::parent_id())?;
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
    stream: UnixStream,
    reader: BufReader<UnixStream>,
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
        let stream = UnixStream::connect(&path).map_err(|_| CliError::not_running())?;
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
        self.write(Request::new(id.clone(), params, auth))?;
        self.stream.set_read_timeout(Some(timeout))?;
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
    pub fn try_clone_stream(&self) -> Result<UnixStream, CliError> {
        Ok(self.stream.try_clone()?)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The parent walk finds a process by the name it was started under, also a script's.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_agent_parent_is_found_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("codex");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut child = std::process::Command::new(&script).spawn().unwrap();
        let pid = child.id();
        // The script runs `sleep` as its child: from the sleep up, the script is the Codex.
        let mut found = None;
        for _ in 0..50 {
            let kids =
                std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
            if let Some(k) = kids.split_whitespace().next().and_then(|k| k.parse::<u32>().ok()) {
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
        if let Some(p) = i32::try_from(sleeper)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
