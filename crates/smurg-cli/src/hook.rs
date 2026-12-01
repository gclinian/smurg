//! `smurg hook <event>`: the Claude Code hook entry (section 7). It is on the path of every tool call,
//! so it is a fast path: no argument parser, one socket round trip capped at 1.5 s, and it fails open:
//! on any failure it prints `{}` and exits 0. Outside a smurg session it prints `{}` at once.
//!
//! The session is the one smurg started this Claude Code in (its variables), else the registered
//! session of this Claude Code (its link file, found by `CLAUDE_PID`).
//!
//! `smurg hook wait` is the plugin's `asyncRewake` hook: it waits (as long as Claude Code lets it)
//! until its registered session is idle and has mail, then prints the fixed note on stderr and exits
//! with 2, which wakes Claude Code. In every other case it exits with 0 and says nothing: a session
//! smurg started (the note is typed there), no registered session, a newer `wait` of the same session,
//! the session's end, and a run nobody attends (`claude -p`), which would otherwise not end while the
//! hook waits.

use smurg_proto::ids::SessionId;
use smurg_proto::local::{
    Auth, HOOK_TIMEOUT_MS, HookEvent, HookParams, HookPayload, HookResult, Request, RequestId, ServerMessage,
    SessionWaitParams, SessionWaitResult, wake_note,
};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The most hook input read from stdin.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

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
    if let Some((session, token)) = crate::client::started_session() {
        let socket = std::env::var_os("SMURG_SOCKET").filter(|s| !s.is_empty())?;
        return Some((session, token, socket));
    }
    let link = crate::client::registered_session()?;
    let socket = crate::client::socket_path().ok()?.into_os_string();
    Some((link.session, link.token, socket))
}

/// The variable Claude Code sets to `0` for the hooks and commands of a run nobody attends (`claude
/// -p`), and to `1` for an interactive session. Seen with Claude Code 2.1.333; its documentation does
/// not list it, so only the value `0` is acted on.
const ATTENDED_VAR: &str = "CLAUDE_CODE_SESSION_ATTENDED";

fn wait() -> i32 {
    // Only a registered session is told this way; a session smurg started gets the note typed.
    if crate::client::started_session().is_some() {
        return 0;
    }
    // A run without a person (`claude -p`) does not end while a hook like this one still runs: it
    // would hang after its last turn until mail came. Such a run reads its mail with `smurg check
    // --wait` while it works, and is an agent only that long.
    if std::env::var(ATTENDED_VAR).as_deref() == Ok("0") {
        return 0;
    }
    let Some((session, token, socket)) = identity() else {
        return 0;
    };
    // Claude Code writes the hook input and closes stdin; nothing of it is needed.
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().take(MAX_INPUT), &mut std::io::sink());
    });
    let unread = (|| {
        let req = Request::new(
            RequestId::Num(1),
            SessionWaitParams {},
            Auth::Session { session, token },
        );
        let mut stream = UnixStream::connect(socket).ok()?;
        stream.write_all(req.to_line().ok()?.as_bytes()).ok()?;
        let mut reader = BufReader::new(stream);
        let mut resp = String::new();
        reader.read_line(&mut resp).ok()?;
        match ServerMessage::from_line(&resp).ok()? {
            ServerMessage::Response(r) => Some(r.into_result::<SessionWaitResult>().ok()?.unread),
            ServerMessage::Event(_) => None,
        }
    })()
    .unwrap_or(0);
    if unread == 0 {
        return 0;
    }
    let mut stderr = std::io::stderr();
    let _ = writeln!(stderr, "{}", wake_note(unread as usize));
    let _ = stderr.flush();
    2
}

fn answer(event_arg: Option<&str>) -> Option<String> {
    let (session, token, socket) = identity()?;
    let start = Instant::now();
    let cap = Duration::from_millis(HOOK_TIMEOUT_MS);
    // Claude Code writes the JSON and closes stdin; a reader that never closes it must not hold the
    // hook past its cap.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = Vec::new();
        let _ = std::io::stdin().take(MAX_INPUT).read_to_end(&mut input);
        let _ = tx.send(input);
    });
    let input = rx
        .recv_timeout(cap.checked_sub(start.elapsed())?)
        .unwrap_or_default();
    let v: serde_json::Value = serde_json::from_slice(&input).unwrap_or(serde_json::Value::Null);
    let event = event_arg
        .and_then(HookEvent::parse)
        .or_else(|| v.get("hook_event_name")?.as_str().and_then(HookEvent::parse))?;
    let payload = reduce(&v);
    let req = Request::new(
        RequestId::Num(1),
        HookParams { event, payload },
        Auth::Session { session, token },
    );
    let line = req.to_line().ok()?;
    let left = cap.checked_sub(start.elapsed())?;
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_write_timeout(Some(left)).ok()?;
    stream.write_all(line.as_bytes()).ok()?;
    let left = cap.checked_sub(start.elapsed())?;
    stream
        .set_read_timeout(Some(left.max(Duration::from_millis(1))))
        .ok()?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp).ok()?;
    match ServerMessage::from_line(&resp).ok()? {
        ServerMessage::Response(r) => {
            let result: HookResult = r.into_result().ok()?;
            Some(result.hook_output().to_string())
        }
        ServerMessage::Event(_) => None,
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
    }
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
