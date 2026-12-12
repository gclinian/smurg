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
    API_SETTINGS, Auth, HOOK_TIMEOUT_MS, HookEvent, HookParams, HookPayload, HookResult, LocalOp, Request,
    RequestId, ServerMessage, SessionMeParams, SessionRegisterParams, SessionWaitParams, StatusParams,
    prompt_note, wake_note,
};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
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
    let out = answer(event).unwrap_or_else(|| "{}".to_string());
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{out}");
    let _ = stdout.flush();
    0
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
    let mut stream = UnixStream::connect(socket).map_err(|_| CliError::not_running())?;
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
                if UnixStream::connect(socket).is_err() {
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
        if register(cwd, pid, None, None, true).is_err() {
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
                },
                None,
            )
        })();
        match r {
            Ok(w) if w.unread == 0 && w.prompts.is_empty() => return 0,
            Ok(w) => {
                // What its owner wrote to it in the smurg app is its next prompt; the mail is a count.
                let note = if w.prompts.is_empty() {
                    wake_note(w.unread as usize)
                } else {
                    prompt_note(&w.prompts, w.unread as usize)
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
                if register(cwd, pid, Some(ws), None, true).is_err() {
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

/// Registers this Claude Code by itself (`auto`) with the owner token. With `may_start`, a daemon
/// that was started in the background and is not running (a restart of the computer) is started
/// again first (E2b).
fn register(
    cwd: &Path,
    claude_pid: u32,
    workspace: Option<WorkspaceId>,
    name: Option<String>,
    may_start: bool,
) -> Result<(), CliError> {
    let attempt = || -> Result<(), CliError> {
        let auth = client::owner_auth()?;
        let socket = client::socket_path()?;
        // A daemon of an older smurg (still running after an update) does not know `auto` and would
        // register this Claude Code without the checks that come with it.
        let st = call(
            &socket,
            auth.clone(),
            StatusParams {},
            Some(Duration::from_secs(20)),
        )?;
        if st.api < API_SETTINGS {
            return Err(CliError::new(
                ErrorCode::Conflict,
                format!("the running daemon is smurg {}", st.version),
            ));
        }
        call(
            &socket,
            auth,
            SessionRegisterParams {
                workspace,
                cwd: cwd.to_string_lossy().into_owned(),
                name: name.clone(),
                title: None,
                claude_pid,
                auto: true,
            },
            Some(Duration::from_secs(20)),
        )
        .map(|_| ())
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
            match register(cwd, claude_pid, Some(ws), name.clone(), false) {
                Ok(()) => return identity(),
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
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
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
}
