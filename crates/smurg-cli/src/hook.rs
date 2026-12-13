//! `smurg hook <event>`: the Claude Code hook entry (section 7). It is on the path of every tool call,
//! so it is a fast path: no argument parser, one socket round trip capped at 1.5 s, and it fails open:
//! on any failure it prints `{}` and exits 0. For a Claude Code that is not an agent it prints `{}` at
//! once, except two answers it gives without a session: the `PreToolUse` approval of smurg's read-only
//! commands and an agent's own messages ([`crate::approve`]; it reads `config.json` itself, never the
//! daemon) and the notice at `SessionStart` and `Stop` that this Claude Code becomes an agent by
//! itself.
//!
//! The session is the one smurg started this Claude Code in (its variables), else the registered
//! session of this Claude Code (its link file, found by `CLAUDE_PID`).
//!
//! `smurg hook wait` is the plugin's `asyncRewake` hook: it waits (as long as Claude Code lets it)
//! until its registered session is idle and has mail, then prints the fixed note on stderr and exits
//! with 2, which wakes Claude Code. A Claude Code in a workspace folder that is not an agent yet is
//! registered here first (section 7a); when the daemon restarts, the waiting hook registers it again
//! under the same name; after a restart of the computer, or when its link file outlived a daemon that
//! crashed, it starts a daemon that was started in the background again (E2b). In every other case it exits with 0 and says nothing: a session smurg
//! started (the note is typed there), no session, a newer `wait` of the same session, the session's
//! end, and a run nobody attends (`claude -p`), which would otherwise not end while the hook waits.

use crate::client::{self, CliError};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{SessionId, WorkspaceId};
use smurg_proto::local::{
    API_AGENTS, API_SETTINGS, Auth, HOOK_TIMEOUT_MS, HookEvent, HookParams, HookPayload, HookResult, LocalOp,
    Request, RequestId, ServerMessage, SessionMeParams, SessionRegisterParams, SessionRegisterResult,
    SessionWaitParams, StatusParams, agent_link_name, approval_output, owner_prompts, prompt_note, wake_note,
};
use smurg_proto::types::AgentKind;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most hook input read from stdin.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

/// The answer that approves a tool call without Claude Code's prompt.
const ALLOW: &str = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#;

/// How long `hook wait` tries to register its Claude Code again after the daemon went away.
const REREGISTER_FOR: Duration = Duration::from_secs(600);
/// How often it tries.
const REREGISTER_EVERY: Duration = Duration::from_secs(2);
/// What [`call`] says when the daemon took the connection and closed it without an answer.
const CLOSED: &str = "the daemon closed the connection";
/// How long [`no_daemon`] waits for the socket of a daemon that is ending to close.
const ENDING_FOR: Duration = Duration::from_secs(5);

/// Runs the hook named by the arguments after `hook` and returns the process exit code: 0, or 2 from
/// `wait` when its session has mail.
pub fn run(args: &[String]) -> i32 {
    let event = args.first().map(String::as_str);
    if event == Some("wait") {
        return wait();
    }
    let out = match agent_arg(args.get(1..).unwrap_or_default()) {
        None | Some(Some(AgentKind::Claude)) => answer(event),
        Some(Some(agent)) => agent_answer(event, agent),
        // An agent this smurg does not know: valid JSON, and nothing else.
        Some(None) => None,
    }
    .unwrap_or_else(|| "{}".to_string());
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{out}");
    let _ = stdout.flush();
    0
}

/// `--agent <name>` (or `--agent=<name>`) among the arguments after the event: `None` without it,
/// `Some(None)` for a name this smurg does not know.
fn agent_arg(args: &[String]) -> Option<Option<AgentKind>> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--agent" {
            return Some(it.next().and_then(|n| AgentKind::parse(n)));
        }
        if let Some(n) = a.strip_prefix("--agent=") {
            return Some(AgentKind::parse(n));
        }
    }
    None
}

/// The session a hook speaks for and the daemon's socket.
fn identity() -> Option<(SessionId, String, OsString)> {
    if let Some((session, token)) = client::started_session() {
        let socket = std::env::var_os("SMURG_SOCKET").filter(|s| !s.is_empty())?;
        return Some((session, token, socket));
    }
    let link = client::registered_session()?;
    let socket = client::socket_path().ok()?.into_os_string();
    Some((link.session, link.token, socket))
}

/// The variable Claude Code sets to `0` for the hooks and commands of a run nobody attends (`claude
/// -p`), and to `1` for an interactive session. Seen with Claude Code 2.1.333; its documentation does
/// not list it, so only the value `0` is acted on.
const ATTENDED_VAR: &str = "CLAUDE_CODE_SESSION_ATTENDED";

fn unattended() -> bool {
    std::env::var(ATTENDED_VAR).as_deref() == Ok("0")
}

/// The hook input on stdin as JSON, read for at most `limit` (Claude Code writes it and closes stdin;
/// a reader that never closes it must not hold the hook). `Null` when there is none.
fn read_input(limit: Duration) -> serde_json::Value {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = Vec::new();
        let _ = std::io::stdin().take(MAX_INPUT).read_to_end(&mut input);
        let _ = tx.send(input);
    });
    let input = rx.recv_timeout(limit).unwrap_or_default();
    serde_json::from_slice(&input).unwrap_or(serde_json::Value::Null)
}

/// One request on a new connection to the daemon. A refused connection is `daemon_not_running`; a
/// connection that ends or fails before the answer is `unavailable`.
fn call<P: LocalOp>(
    socket: &Path,
    auth: Auth,
    params: P,
    timeout: Option<Duration>,
) -> Result<P::Result, CliError> {
    let gone = || CliError::new(ErrorCode::Unavailable, CLOSED);
    let line = Request::new(RequestId::Num(1), params, auth)
        .to_line()
        .map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
    let mut stream = smurg_daemon::local::connect(socket).map_err(|_| CliError::not_running())?;
    stream.set_write_timeout(timeout)?;
    stream.set_read_timeout(timeout)?;
    stream.write_all(line.as_bytes()).map_err(|_| gone())?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut resp = String::new();
        match reader.read_line(&mut resp) {
            Ok(0) | Err(_) => return Err(gone()),
            Ok(_) => {}
        }
        match ServerMessage::from_line(&resp).map_err(|e| CliError::new(ErrorCode::Decode, e.to_string()))? {
            ServerMessage::Response(r) => {
                return r.into_result().map_err(|e| CliError::new(e.code, e.message));
            }
            ServerMessage::Event(_) => {}
        }
    }
}

/// True when a call failed because no daemon runs. A daemon that is ending without a clean stop (a
/// crash, a `kill -9`) still takes connections until its last thread has ended, and closes them
/// without an answer: after such a call this waits, for at most 5 s, until nothing listens on the
/// socket any more.
fn no_daemon(e: &CliError, socket: &Path) -> bool {
    match e.code {
        ErrorCode::DaemonNotRunning => true,
        ErrorCode::Unavailable if e.message == CLOSED => {
            let until = Instant::now() + ENDING_FOR;
            loop {
                if !smurg_daemon::local::answers(socket) {
                    return true;
                }
                if Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        _ => false,
    }
}

fn wait() -> i32 {
    // Only a registered session is told this way; a session smurg started gets the note typed.
    if client::started_session().is_some() {
        return 0;
    }
    // A run without a person (`claude -p`) does not end while a hook like this one still runs: it
    // would hang after its last turn until mail came. Such a run reads its mail with `smurg check
    // --wait` while it works, and is an agent only that long.
    if unattended() {
        return 0;
    }
    let input = read_input(Duration::from_secs(1));
    let cwd = input
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let pid = client::claude_pid();
    // Where this Claude Code keeps the conversation: its owner reads it in the smurg app.
    let transcript_path = transcript_path(&input);

    // A Claude Code in a workspace folder becomes an agent by itself.
    let mut ident = identity();
    // The workspace of a link file: a link that outlived its daemon (a crash, a `kill -9`) is stale,
    // and its Claude Code is registered again there (below).
    let mut stale_link = client::registered_session().map(|l| l.workspace);
    if ident.is_none() {
        let (Some(pid), Some(cwd)) = (pid, cwd.as_deref()) else {
            return 0;
        };
        if register(cwd, pid, None, None, true, &Registrant::claude()).is_err() {
            return 0;
        }
        ident = identity();
    }
    let Some((mut session, mut token, mut socket)) = ident else {
        return 0;
    };
    loop {
        // Only the first connect (as for a Claude Code with no link), not the reconnect loop.
        let link_ws = stale_link.take();
        let mut remembered: Option<(String, WorkspaceId)> = None;
        let r = (|| {
            let auth = || Auth::Session {
                session,
                token: token.clone(),
            };
            let me = call(
                Path::new(&socket),
                auth(),
                SessionMeParams {},
                Some(Duration::from_secs(20)),
            )?;
            remembered = Some((me.session.name, me.workspace));
            call(
                Path::new(&socket),
                auth(),
                SessionWaitParams {
                    prompts: true,
                    transcript_path: transcript_path.clone(),
                    note: true,
                },
                None,
            )
        })();
        match r {
            Ok(w) if w.unread == 0 && w.prompts.is_empty() && w.note.is_none() => return 0,
            Ok(w) => {
                // What was written to it in the smurg app is its next prompt, under the sentences the
                // daemon chose for who wrote it (an older daemon sends only its owner's texts); the mail
                // is a count.
                let note = if let Some(note) = w.note {
                    note
                } else if w.prompts.is_empty() {
                    wake_note(w.unread as usize)
                } else {
                    prompt_note(&owner_prompts(&w.prompts), w.unread as usize)
                };
                let mut stderr = std::io::stderr();
                let _ = writeln!(stderr, "{note}");
                let _ = stderr.flush();
                return 2;
            }
            // A link file whose daemon is gone without a clean stop (a crash or a `kill -9` leaves
            // the links), or is ending that way right now: start that daemon again when it was
            // started in the background (E2b, the same rule as for a Claude Code with no link), and
            // register this Claude Code again in the link's workspace.
            Err(e) if remembered.is_none() && link_ws.is_some() && no_daemon(&e, Path::new(&socket)) => {
                let (Some(pid), Some(cwd), Some(ws)) = (pid, cwd.as_deref(), link_ws) else {
                    return 0;
                };
                if register(cwd, pid, Some(ws), None, true, &Registrant::claude()).is_err() {
                    return 0;
                }
                match identity() {
                    Some((s, t, k)) => (session, token, socket) = (s, t, k),
                    None => return 0,
                }
                continue;
            }
            // The daemon stops or went away: register again with the next one, under the same name.
            Err(e) if matches!(e.code, ErrorCode::Unavailable | ErrorCode::DaemonNotRunning) => {}
            Err(_) => return 0,
        }
        let (Some(pid), Some(cwd), Some((name, ws))) = (pid, cwd.as_deref(), remembered) else {
            return 0;
        };
        match register_again(cwd, pid, name, ws) {
            Some((s, t, k)) => (session, token, socket) = (s, t, k),
            None => return 0,
        }
    }
}

/// Which agent registers itself, and how long each call to the daemon may take.
struct Registrant {
    agent: AgentKind,
    /// The agent's own session id (Codex, Antigravity).
    session: Option<String>,
    /// The read timeout of each call.
    each: Duration,
}

impl Registrant {
    /// A Claude Code, from `hook wait` (it has the time).
    fn claude() -> Self {
        Registrant {
            agent: AgentKind::Claude,
            session: None,
            each: Duration::from_secs(20),
        }
    }
}

/// Registers this agent by itself (`auto`) with the owner token, and answers the register's result
/// and the workspace's name. With `may_start`, a daemon that was started in the background and is not
/// running (a restart of the computer) is started again first (E2b).
fn register(
    cwd: &Path,
    claude_pid: u32,
    workspace: Option<WorkspaceId>,
    name: Option<String>,
    may_start: bool,
    who: &Registrant,
) -> Result<(SessionRegisterResult, String), CliError> {
    let attempt = || -> Result<(SessionRegisterResult, String), CliError> {
        let auth = client::owner_auth()?;
        let socket = client::socket_path()?;
        // A daemon of an older smurg (still running after an update) does not know `auto` and would
        // register this Claude Code without the checks that come with it; one before `api` 4 would
        // take another agent for a Claude Code.
        let st = call(&socket, auth.clone(), StatusParams {}, Some(who.each))?;
        let need = if who.agent == AgentKind::Claude {
            API_SETTINGS
        } else {
            API_AGENTS
        };
        if st.api < need {
            return Err(CliError::new(
                ErrorCode::Conflict,
                format!("the running daemon is smurg {}", st.version),
            ));
        }
        let r = call(
            &socket,
            auth,
            SessionRegisterParams {
                workspace,
                cwd: cwd.to_string_lossy().into_owned(),
                name: name.clone(),
                title: None,
                claude_pid,
                agent: who.agent.wire(),
                agent_session: who.session.clone(),
                auto: true,
            },
            Some(who.each),
        )?;
        let ws_name = st
            .workspaces
            .iter()
            .find(|w| w.id == r.workspace)
            .map(|w| w.name.clone())
            .unwrap_or_default();
        Ok((r, ws_name))
    };
    match attempt() {
        Err(e)
            if may_start
                && client::socket_path().is_ok_and(|s| no_daemon(&e, &s))
                && start_again_wanted() =>
        {
            // Through a short-lived `smurg daemon --background`: the daemon is then no child of
            // this hook, which runs on inside Claude Code's process tree.
            crate::setup::start_detached()?;
            attempt()
        }
        r => r,
    }
}

/// True when a daemon was started in the background and not stopped with `smurg stop` (its marker
/// `run/daemon.started` exists), and `config.json` does not turn auto-register off.
fn start_again_wanted() -> bool {
    let Ok(run) = client::run_dir() else {
        return false;
    };
    if !run.join("daemon.started").exists() {
        return false;
    }
    let Ok(state) = client::daemon_state_dir() else {
        return false;
    };
    let path = smurg_daemon::StatePaths::new(state).config();
    let off = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v.get("auto_register") == Some(&serde_json::Value::Bool(false)));
    !off
}

/// After the daemon went away: every 2 s, while this Claude Code runs and for at most 10 minutes,
/// registers it again in its workspace under its name (another name when that one is taken). `None`
/// when that is given up (for example auto-register is off, or it left).
fn register_again(
    cwd: &Path,
    claude_pid: u32,
    name: String,
    ws: WorkspaceId,
) -> Option<(SessionId, String, OsString)> {
    let deadline = Instant::now() + REREGISTER_FOR;
    let mut name = Some(name);
    while Instant::now() < deadline && crate::setup::pid_alive(claude_pid) {
        std::thread::sleep(REREGISTER_EVERY);
        loop {
            match register(
                cwd,
                claude_pid,
                Some(ws),
                name.clone(),
                false,
                &Registrant::claude(),
            ) {
                Ok(_) => return identity(),
                Err(e)
                    if e.code == ErrorCode::Conflict
                        && e.message.contains("already runs")
                        && name.is_some() =>
                {
                    name = None;
                }
                // `smurg setup` registered it again first.
                Err(e) if e.code == ErrorCode::Conflict && e.message.contains("registered already") => {
                    return identity();
                }
                Err(e) if matches!(e.code, ErrorCode::Conflict | ErrorCode::NotFound) => return None,
                Err(_) => break,
            }
        }
    }
    None
}

fn answer(event_arg: Option<&str>) -> Option<String> {
    let start = Instant::now();
    let cap = Duration::from_millis(HOOK_TIMEOUT_MS);
    let ident = identity();
    let arg_event = event_arg.and_then(HookEvent::parse);
    // Without a session only `PreToolUse` (the approval), and `SessionStart` and `Stop` (the notice:
    // `hook wait` registers a Claude Code by itself at either) read their input; every other hook
    // answers at once.
    if ident.is_none()
        && !matches!(
            arg_event,
            Some(HookEvent::PreToolUse | HookEvent::SessionStart | HookEvent::Stop)
        )
    {
        return None;
    }
    let v = read_input(cap.checked_sub(start.elapsed())?);
    let event = arg_event.or_else(|| v.get("hook_event_name")?.as_str().and_then(HookEvent::parse))?;
    let approved = event == HookEvent::PreToolUse
        && crate::approve::Ctx::from_env().is_some_and(|ctx| crate::approve::decide(&v, &ctx));
    let Some((session, token, socket)) = ident else {
        if approved {
            return Some(ALLOW.to_string());
        }
        if matches!(event, HookEvent::SessionStart | HookEvent::Stop) {
            return notice(&v, start, cap);
        }
        return None;
    };
    let mut payload = reduce(&v);
    // A Claude Code its person started: its owner reads the conversation in the smurg app, and the
    // daemon learns here where it is kept. A session smurg started has its terminal for that.
    if client::started_session().is_none() {
        payload.transcript_path = transcript_path(&v);
    }
    let left = cap.checked_sub(start.elapsed())?;
    let out = call(
        Path::new(&socket),
        Auth::Session { session, token },
        HookParams { event, payload },
        Some(left.max(Duration::from_millis(1))),
    )
    .ok()
    .map(|r: HookResult| r.hook_output().to_string());
    // The daemon's `PreToolUse` answer has no output to merge with the approval.
    if approved {
        return Some(ALLOW.to_string());
    }
    out
}

/// The notice of a Claude Code that is not an agent yet, at `SessionStart` (whatever its source) and
/// at `Stop`: the two events at which `hook wait` registers it by itself, so the person sees the line
/// whenever that can happen (also when the plugin was loaded or the workspace made after this Claude
/// Code started). It is given when `hook wait` will register it: its folder is in a workspace folder
/// that is not the home folder, auto-register is on, and it did not leave. With no daemon running, when
/// `hook wait` will start it again (E2b), the workspaces and the setting are read from the state folder.
fn notice(v: &serde_json::Value, start: Instant, cap: Duration) -> Option<String> {
    let claude_pid = client::claude_pid()?;
    if unattended() {
        return None;
    }
    // This Claude Code ran `smurg session leave`: `hook wait` does not register it again.
    let left = client::run_dir()
        .ok()?
        .join(smurg_proto::local::LEFT_DIR_NAME)
        .join(claude_pid.to_string());
    if left.exists() {
        return None;
    }
    let cwd = v
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    let left = cap.checked_sub(start.elapsed())?;
    let home = smurg_daemon::util::home_dir();
    let status = client::owner_auth().and_then(|auth| {
        call(
            &client::socket_path()?,
            auth,
            StatusParams {},
            Some(left.max(Duration::from_millis(1))),
        )
    });
    let folders: Vec<(String, PathBuf)> = match status {
        Ok(st) => {
            if st.api < API_SETTINGS || !st.auto_register {
                return None;
            }
            st.workspaces
                .iter()
                .filter(|w| w.damaged.is_none())
                .map(|w| (w.name.clone(), PathBuf::from(&w.folder)))
                .collect()
        }
        Err(e) if e.code == ErrorCode::DaemonNotRunning && start_again_wanted() => stored_workspaces(),
        Err(_) => return None,
    };
    let name = workspace_of(&cwd, &folders, home.as_deref())?;
    Some(
        serde_json::json!({
            "systemMessage": format!(
                "smurg: this Claude Code becomes an agent of the workspace {name}; other members' mail and tasks can wake it (smurg session leave to stop)"
            )
        })
        .to_string(),
    )
}

/// The names and folders of the workspaces in the state folder (`workspaces/<id>/workspace.json`),
/// read without the daemon. One that cannot be read is left out.
fn stored_workspaces() -> Vec<(String, PathBuf)> {
    let Ok(state) = client::daemon_state_dir() else {
        return Vec::new();
    };
    let Ok(dirs) = std::fs::read_dir(smurg_daemon::StatePaths::new(state).workspaces()) else {
        return Vec::new();
    };
    dirs.filter_map(Result::ok)
        .filter_map(|d| {
            let bytes = std::fs::read(d.path().join("workspace.json")).ok()?;
            let meta: smurg_daemon::state::WorkspaceMeta = serde_json::from_slice(&bytes).ok()?;
            Some((meta.name, meta.folder))
        })
        .collect()
}

/// The name of the workspace whose folder or worktrees folder holds `cwd` (the deepest folder wins),
/// by the daemon's rule for a Claude Code that registers by itself: no only-workspace fallback, and
/// not a workspace whose folder is the home folder or holds it.
fn workspace_of(cwd: &Path, workspaces: &[(String, PathBuf)], home: Option<&Path>) -> Option<String> {
    let canon = |p: &Path| smurg_daemon::os::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let cwd = canon(cwd);
    let mut best: Option<(usize, &str, PathBuf)> = None;
    for (name, folder) in workspaces {
        let folder = canon(folder);
        let depth = if cwd.starts_with(&folder) {
            folder.components().count()
        } else {
            let trees = smurg_daemon::worktrees_dir(&folder);
            match cwd.strip_prefix(&trees).ok().and_then(|r| r.components().next()) {
                Some(_) => trees.components().count() + 1,
                None => continue,
            }
        };
        if best.as_ref().is_none_or(|(d, _, _)| depth > *d) {
            best = Some((depth, name, folder));
        }
    }
    let (_, name, folder) = best?;
    if home.is_some_and(|h| smurg_daemon::util::holds_home(&folder, h)) {
        return None;
    }
    Some(name.to_string())
}

// --- Codex and Antigravity (section 7b) -----------------------------------------------------------

/// The whole time an agent's hook may take at `SessionStart` (its hook timeout is 20 s there: time
/// to register, and to start a daemon that was started in the background again).
const AGENT_START_CAP: Duration = Duration::from_secs(15);
/// The whole time at every other event (its hook timeout is 5 s).
const AGENT_CAP: Duration = Duration::from_millis(4000);
/// The whole time at Codex's `SessionEnd` (its hook timeout is 3 s).
const AGENT_END_CAP: Duration = Duration::from_millis(2500);
/// How long an agent's hook waits for its input.
const AGENT_INPUT: Duration = Duration::from_millis(1000);
/// A variable that names the agent's process for the hook of `--agent`, in the place of the parent
/// walk: for tests, where no process is named `codex` or `agy`. Read only with `--agent`.
const AGENT_PID_VAR: &str = "SMURG_AGENT_PID";

/// A hook input of Codex or Antigravity, in the shape of Claude Code's (`session_id`,
/// `transcript_path`, `cwd`, `tool_name`, `tool_input.command`, `stop_hook_active`, `source`), and
/// the event it is to smurg. `None`: an event smurg does not hook (Antigravity's `PreInvocation`
/// after the first of a turn, `PostInvocation`), answered with `{}` and no daemon call.
fn translate(
    agent: AgentKind,
    arg: Option<&str>,
    v: &serde_json::Value,
) -> Option<(HookEvent, serde_json::Value)> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str());
    match agent {
        AgentKind::Claude => None,
        // The same names and fields as Claude Code; it has no `Notification`.
        AgentKind::Codex => {
            let name = arg.or_else(|| s("hook_event_name"))?;
            let event = HookEvent::parse(name).filter(|e| *e != HookEvent::Notification)?;
            Some((event, v.clone()))
        }
        AgentKind::Antigravity => {
            let name = arg.or_else(|| s("hookEventName"))?;
            let event = match name {
                "SessionStart" => HookEvent::SessionStart,
                // Only the first invocation of a turn is the prompt; the others are the model's steps.
                "PreInvocation" if v.get("invocationNum").and_then(|n| n.as_u64()) == Some(0) => {
                    HookEvent::UserPromptSubmit
                }
                "PreToolUse" => HookEvent::PreToolUse,
                "PostToolUse" => HookEvent::PostToolUse,
                "Stop" => HookEvent::Stop,
                _ => return None,
            };
            let mut out = serde_json::json!({"hook_event_name": event.as_str()});
            for (from, to) in [
                ("conversationId", "session_id"),
                ("transcriptPath", "transcript_path"),
                ("cwd", "cwd"),
            ] {
                if let Some(x) = s(from) {
                    out[to] = x.into();
                }
            }
            if let Some(active) = v.get("continuationActive").and_then(|b| b.as_bool()) {
                out["stop_hook_active"] = active.into();
            }
            if let Some(call) = v.get("toolCall") {
                let name = call.get("name").and_then(|n| n.as_str()).unwrap_or_default();
                // `args` may come as an object or as JSON text.
                let args = match call.get("args") {
                    Some(serde_json::Value::String(t)) => serde_json::from_str(t).unwrap_or_default(),
                    Some(a) => a.clone(),
                    None => serde_json::Value::Null,
                };
                if name == "run_command" {
                    out["tool_name"] = "Bash".into();
                    if let Some(c) = args.get("CommandLine").and_then(|c| c.as_str()) {
                        out["tool_input"] = serde_json::json!({ "command": c });
                        // The folder the command is to run in, when the call names one.
                        if let Some(dir) = args.get("Cwd").and_then(|d| d.as_str()) {
                            out["tool_input"]["workdir"] = dir.into();
                        }
                    }
                } else if !name.is_empty() {
                    out["tool_name"] = name.into();
                }
            }
            Some((event, out))
        }
    }
}

/// The process id of the agent this hook runs for: [`AGENT_PID_VAR`], else the nearest parent named
/// like its command. For a Codex that runs through Codex's shared background server that is the
/// Codex in a terminal in the conversation's folder `cwd` ([`client::terminal_of`]), and none when
/// the conversation's file says that it is not a terminal's ([`codex_in_terminal`]). When no parent
/// has the command's name: the hook's parent for Codex (it runs its hooks itself), and for
/// Antigravity the parent of the shell that runs the hook (section 7b).
fn agent_pid(agent: AgentKind, cwd: Option<&Path>, transcript: Option<&str>) -> Option<u32> {
    if let Some(pid) = std::env::var(AGENT_PID_VAR)
        .ok()
        .and_then(|p| p.trim().parse::<u32>().ok())
        .filter(|p| *p > 1)
    {
        return Some(pid);
    }
    let parent = smurg_daemon::os::parent_id()?;
    match client::agent_parent(agent, parent) {
        Some(pid) => {
            if agent == AgentKind::Codex
                && client::is_codex_server_process(pid)
                && !codex_in_terminal(transcript)
            {
                return None;
            }
            client::terminal_of(agent, pid, cwd)
        }
        None if agent == AgentKind::Antigravity => client::above_shell(parent),
        None => Some(parent).filter(|p| *p > 1),
    }
}

/// The most of a conversation file's first line that [`codex_in_terminal`] reads.
const META_MAX: u64 = 1024 * 1024;

/// False when Codex's conversation file says that the conversation was not begun by a Codex in a
/// terminal: its first line (`session_meta`) names who began it (`originator`, `codex-tui` for a
/// terminal). Codex's app and editors run their conversations in the same background server, and such
/// a conversation is no agent (section 7b). True when the file or the field cannot be read.
fn codex_in_terminal(transcript: Option<&str>) -> bool {
    use std::io::{BufRead, Read};
    let Some(path) = transcript else {
        return true;
    };
    let Ok(file) = std::fs::File::open(path) else {
        return true;
    };
    let mut line = Vec::new();
    if std::io::BufReader::new(file.take(META_MAX))
        .read_until(b'\n', &mut line)
        .is_err()
    {
        return true;
    }
    originator_is_terminal(&line)
}

/// [`codex_in_terminal`] for the first line of a conversation file.
fn originator_is_terminal(line: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
        return true;
    };
    match v
        .get("payload")
        .and_then(|p| p.get("originator"))
        .and_then(|o| o.as_str())
    {
        Some(o) => o == "codex-tui",
        None => true,
    }
}

/// True when a tool call is to run in another folder than the hook's `cwd` (Antigravity's `Cwd`,
/// a `workdir` or `cwd` of Codex's tool input): smurg's own command is then not approved by itself,
/// because the approval reads a relative `--body-file` against `cwd` while the command would read it
/// in that other folder. A folder that cannot be resolved counts as another one.
fn runs_elsewhere(input: &serde_json::Value) -> bool {
    let Some(tool) = input.get("tool_input") else {
        return false;
    };
    let named = ["workdir", "cwd", "Cwd"]
        .iter()
        .find_map(|k| tool.get(*k).and_then(|d| d.as_str()))
        .filter(|d| !d.trim().is_empty());
    let Some(named) = named else {
        return false;
    };
    let Some(cwd) = input
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
    else {
        return true;
    };
    let real = |p: &Path| smurg_daemon::os::canonicalize(p).ok();
    match (real(&Path::new(cwd).join(named)), real(Path::new(cwd))) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    }
}

/// The session an agent's hook speaks for: the one smurg started it in (its variables), else the
/// registered session of its own session id (its link file), else of its process (`pid` is asked
/// for only then: finding it can cost a look at the machine's processes).
fn agent_identity(
    agent: AgentKind,
    id: Option<&str>,
    pid: impl FnOnce() -> Option<u32>,
) -> Option<(SessionId, String, OsString)> {
    if let Some((session, token)) = client::started_session() {
        let socket = std::env::var_os("SMURG_SOCKET").filter(|s| !s.is_empty())?;
        return Some((session, token, socket));
    }
    let link = id
        .and_then(|id| agent_link_name(agent, id))
        .and_then(|n| client::read_link(&n))
        .or_else(|| pid().and_then(|p| client::read_link(&format!("{p}.json"))))?;
    let socket = client::socket_path().ok()?.into_os_string();
    Some((link.session, link.token, socket))
}

/// `smurg hook <event> --agent codex|antigravity`: reads the input, translates it, answers the
/// approval of smurg's own commands, registers the agent by itself at `SessionStart`,
/// `UserPromptSubmit` and `Stop` when it is in a workspace folder and not an agent yet (the rules of
/// section 7a), sends the hook to the daemon and prints the answer in the agent's form. It always
/// prints JSON (Codex takes plain text at `Stop` for an error) and fails open: `{}`.
fn agent_answer(event_arg: Option<&str>, agent: AgentKind) -> Option<String> {
    let start = Instant::now();
    let v = read_input(AGENT_INPUT);
    let (event, input) = translate(agent, event_arg, &v)?;
    let cap = match (event, agent) {
        (HookEvent::SessionStart, _) => AGENT_START_CAP,
        // Codex ends this hook after 3 s.
        (HookEvent::SessionEnd, AgentKind::Codex) => AGENT_END_CAP,
        _ => AGENT_CAP,
    };
    let left = || cap.checked_sub(start.elapsed()).filter(|d| !d.is_zero());
    // smurg's own commands, decided here without the daemon.
    let approved = matches!(
        (agent, event),
        (AgentKind::Codex, HookEvent::PermissionRequest) | (AgentKind::Antigravity, HookEvent::PreToolUse)
    ) && !runs_elsewhere(&input)
        && crate::approve::Ctx::from_env().is_some_and(|ctx| crate::approve::decide(&input, &ctx));
    let approval = || Some(approval_output(agent).to_string());
    let id = input
        .get("session_id")
        .and_then(|x| x.as_str())
        .filter(|x| !x.is_empty());
    // The agent's process is looked for at most once, and only when the session id finds no session.
    let folder = input
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map(PathBuf::from);
    let registers = matches!(
        event,
        HookEvent::SessionStart | HookEvent::UserPromptSubmit | HookEvent::Stop
    );
    let conversation = transcript_path(&input);
    let pid = std::cell::OnceCell::new();
    // Only at the events that register: the others come with every tool call.
    let pid = || {
        *pid.get_or_init(|| {
            registers
                .then(|| agent_pid(agent, folder.as_deref(), conversation.as_deref()))
                .flatten()
        })
    };
    let mut ident = agent_identity(agent, id, pid);
    let mut notice: Option<String> = None;
    if ident.is_none()
        && registers
        && let Some(pid) = pid()
        && let Some(each) = left()
        && let Some(name) = register_agent(agent, &input, pid, id, event == HookEvent::SessionStart, each)
    {
        notice = Some(name);
        ident = agent_identity(agent, id, || Some(pid));
    }
    let Some((session, token, socket)) = ident else {
        return if approved { approval() } else { None };
    };
    let mut payload = reduce(&input);
    if client::started_session().is_none() {
        payload.transcript_path = transcript_path(&input);
    }
    // A question this hook answers itself is no question to the person: the daemon hears of a tool
    // call, not of a session that waits.
    let told = if approved && event == HookEvent::PermissionRequest {
        HookEvent::PreToolUse
    } else {
        event
    };
    let r = left().and_then(|t| {
        call(
            Path::new(&socket),
            Auth::Session { session, token },
            HookParams { event: told, payload },
            Some(t),
        )
        .ok()
    });
    if approved {
        return approval();
    }
    let mut out = r
        .map(|r: HookResult| r.hook_output_for(agent))
        .unwrap_or_else(|| serde_json::json!({}));
    // The person sees one line when their Codex became an agent; Antigravity shows nothing of it.
    if agent == AgentKind::Codex
        && let Some(ws) = notice
        && let Some(o) = out.as_object_mut()
    {
        o.insert(
            "systemMessage".into(),
            format!(
                "smurg: this Codex becomes an agent of the workspace {ws}; other members' mail and tasks can wake it (smurg session leave to stop)"
            )
            .into(),
        );
    }
    Some(out.to_string())
}

/// Registers the agent of a hook by itself (`auto`), when the daemon's rules let it (a workspace
/// folder that is not the home folder, auto-register on, it did not leave). The workspace's name when
/// a new session was made; `None` otherwise (registered already, refused, no daemon).
fn register_agent(
    agent: AgentKind,
    input: &serde_json::Value,
    pid: u32,
    id: Option<&str>,
    may_start: bool,
    each: Duration,
) -> Option<String> {
    if client::started_session().is_some() {
        return None;
    }
    // This agent ran `smurg session leave`: it is not made an agent again by itself.
    let left = client::run_dir()
        .ok()?
        .join(smurg_proto::local::LEFT_DIR_NAME)
        .join(pid.to_string());
    if left.exists() {
        return None;
    }
    let cwd = input
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    let who = Registrant {
        agent,
        session: id.map(str::to_string),
        each,
    };
    match register(&cwd, pid, None, None, may_start, &who) {
        Ok((r, ws)) if r.created => Some(ws),
        _ => None,
    }
}

/// The reduced payload: never prompt text, tool input, a notification's message or model output.
fn reduce(v: &serde_json::Value) -> HookPayload {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
    HookPayload {
        claude_session_id: s("session_id"),
        cwd: s("cwd"),
        tool_name: s("tool_name"),
        notification_type: s("notification_type"),
        stop_hook_active: v.get("stop_hook_active").and_then(|x| x.as_bool()),
        source: s("source"),
        reason: s("reason"),
        transcript_path: None,
    }
}

/// `transcript_path` of a hook input: the file Claude Code keeps the conversation in.
fn transcript_path(v: &serde_json::Value) -> Option<String> {
    v.get("transcript_path")
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
}

#[cfg(test)]
mod tests {
    use super::{codex_in_terminal, originator_is_terminal, runs_elsewhere, translate};
    use smurg_proto::local::HookEvent;
    use smurg_proto::types::AgentKind;

    #[test]
    fn reduce_drops_content() {
        let v = serde_json::json!({
            "session_id": "abc", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": "rm -rf /"}, "prompt": "secret", "cwd": "/w",
            "message": "the notification text", "notification_type": "permission_prompt"
        });
        let p = super::reduce(&v);
        let j = serde_json::to_string(&p).unwrap_or_default();
        assert!(!j.contains("rm -rf") && !j.contains("secret") && !j.contains("notification text"));
        assert_eq!(p.tool_name.as_deref(), Some("Bash"));
        assert_eq!(p.notification_type.as_deref(), Some("permission_prompt"));
    }

    #[test]
    fn the_agent_argument() {
        let a = |v: &[&str]| super::agent_arg(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&[]), None);
        assert_eq!(a(&["--agent", "codex"]), Some(Some(AgentKind::Codex)));
        assert_eq!(a(&["--agent=antigravity"]), Some(Some(AgentKind::Antigravity)));
        assert_eq!(a(&["--agent", "nope"]), Some(None));
        assert_eq!(a(&["--agent"]), Some(None));
    }

    /// Antigravity's input becomes Claude Code's shape; only the first invocation of a turn is a
    /// prompt, and `PostInvocation` is not hooked.
    #[test]
    fn antigravity_input_is_translated() {
        let v = serde_json::json!({"conversationId": "c-1", "transcriptPath": "/h/t/transcript.jsonl",
            "cwd": "/w", "hookEventName": "PreToolUse", "lastUserInput": "secret",
            "toolCall": {"name": "run_command", "args": "{\"CommandLine\": \"smurg check\"}"}});
        let (ev, out) = super::translate(AgentKind::Antigravity, None, &v).unwrap();
        assert_eq!(ev, HookEvent::PreToolUse);
        assert_eq!(out["session_id"], "c-1");
        assert_eq!(out["transcript_path"], "/h/t/transcript.jsonl");
        assert_eq!(out["tool_name"], "Bash");
        assert_eq!(out["tool_input"]["command"], "smurg check");
        assert!(!out.to_string().contains("secret"));
        let turn = |n: u64| serde_json::json!({"hookEventName": "PreInvocation", "invocationNum": n});
        assert_eq!(
            super::translate(AgentKind::Antigravity, None, &turn(0)).map(|x| x.0),
            Some(HookEvent::UserPromptSubmit)
        );
        assert!(super::translate(AgentKind::Antigravity, None, &turn(1)).is_none());
        assert!(super::translate(AgentKind::Antigravity, Some("PostInvocation"), &turn(0)).is_none());
        let stop = serde_json::json!({"continuationActive": true});
        let (ev, out) = super::translate(AgentKind::Antigravity, Some("Stop"), &stop).unwrap();
        assert_eq!(
            (ev, out["stop_hook_active"].clone()),
            (HookEvent::Stop, serde_json::json!(true))
        );
        // Codex: Claude Code's shape already, no `Notification`.
        let n = serde_json::json!({"hook_event_name": "Notification"});
        assert!(super::translate(AgentKind::Codex, None, &n).is_none());
        let p = serde_json::json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"});
        assert_eq!(
            super::translate(AgentKind::Codex, None, &p).map(|x| x.0),
            Some(HookEvent::PermissionRequest)
        );
    }

    /// A command that is to run in another folder than the hook's is not approved by itself: the
    /// approval would read `--body-file` in one folder and the command in the other.
    #[test]
    fn a_tool_call_in_another_folder_is_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let here = tmp.path().join("work");
        let other = tmp.path().join("other");
        std::fs::create_dir_all(here.join("sub")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let here_s = here.to_string_lossy().into_owned();
        let input = |tool: serde_json::Value| serde_json::json!({"cwd": here_s, "tool_input": tool});
        let cmd = "smurg send --to a/b --body-file note.md";
        assert!(!runs_elsewhere(&input(serde_json::json!({"command": cmd}))));
        assert!(!runs_elsewhere(&input(
            serde_json::json!({"command": cmd, "workdir": ""})
        )));
        assert!(!runs_elsewhere(&input(
            serde_json::json!({"command": cmd, "workdir": here_s})
        )));
        assert!(!runs_elsewhere(&input(
            serde_json::json!({"command": cmd, "workdir": "."})
        )));
        for dir in [other.to_string_lossy().as_ref(), "sub", "..", "/nowhere/at/all"] {
            assert!(
                runs_elsewhere(&input(serde_json::json!({"command": cmd, "workdir": dir}))),
                "{dir}"
            );
            assert!(runs_elsewhere(&input(
                serde_json::json!({"command": cmd, "cwd": dir})
            )));
        }
        // No folder of the hook to compare with.
        assert!(runs_elsewhere(
            &serde_json::json!({"tool_input": {"command": cmd, "workdir": here_s}})
        ));
        assert!(!runs_elsewhere(&serde_json::json!({"cwd": here_s})));

        // Antigravity names the folder as `Cwd`: the translated input carries it.
        let v = serde_json::json!({"hookEventName": "PreToolUse", "conversationId": "c-1", "cwd": here_s,
            "toolCall": {"name": "run_command", "args": {"CommandLine": cmd, "Cwd": other}}});
        let (event, out) = translate(AgentKind::Antigravity, None, &v).unwrap();
        assert_eq!(event, HookEvent::PreToolUse);
        assert_eq!(out["tool_input"]["command"], cmd);
        assert!(runs_elsewhere(&out), "{out}");
        let v = serde_json::json!({"hookEventName": "PreToolUse", "conversationId": "c-1", "cwd": here_s,
            "toolCall": {"name": "run_command", "args": {"CommandLine": cmd}}});
        assert!(!runs_elsewhere(
            &translate(AgentKind::Antigravity, None, &v).unwrap().1
        ));
    }

    /// Under Codex's shared background server only a conversation begun in a terminal is an agent.
    #[test]
    fn a_conversation_of_codexs_app_is_not_a_terminals() {
        let meta = |originator: &str| {
            format!(
                "{}\n",
                serde_json::json!({"type": "session_meta", "payload": {"id": "t", "originator": originator}})
            )
        };
        assert!(originator_is_terminal(meta("codex-tui").as_bytes()));
        assert!(!originator_is_terminal(meta("Codex Desktop").as_bytes()));
        assert!(!originator_is_terminal(meta("codex_vscode").as_bytes()));
        // What cannot be read decides nothing.
        assert!(originator_is_terminal(
            b"{\"type\":\"session_meta\",\"payload\":{}}\n"
        ));
        assert!(originator_is_terminal(b"not json"));
        assert!(originator_is_terminal(b""));
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("rollout-x.jsonl");
        std::fs::write(&file, meta("Codex Desktop") + "{\"type\":\"other\"}\n").unwrap();
        assert!(!codex_in_terminal(Some(&file.to_string_lossy())));
        std::fs::write(&file, meta("codex-tui")).unwrap();
        assert!(codex_in_terminal(Some(&file.to_string_lossy())));
        assert!(codex_in_terminal(Some("/nowhere/at/all.jsonl")));
        assert!(codex_in_terminal(None));
    }
}
