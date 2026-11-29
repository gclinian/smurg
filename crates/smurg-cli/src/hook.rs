//! `smurg hook <event>`: the Claude Code hook entry (section 7). It is on the path of every tool call,
//! so it is a fast path: no argument parser, one socket round trip capped at 1.5 s, and it fails open:
//! on any failure it prints `{}` and exits 0. Outside a smurg session it prints `{}` at once.

use smurg_proto::local::{
    Auth, HOOK_TIMEOUT_MS, HookEvent, HookParams, HookPayload, HookResult, Request, RequestId, ServerMessage,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The most hook input read from stdin.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

/// Runs the hook and returns the process exit code (always 0).
pub fn run(event_arg: Option<&str>) -> i32 {
    let out = answer(event_arg).unwrap_or_else(|| "{}".to_string());
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{out}");
    let _ = stdout.flush();
    0
}

fn answer(event_arg: Option<&str>) -> Option<String> {
    let session = std::env::var("SMURG_SESSION").ok().filter(|s| !s.is_empty())?;
    let token = std::env::var("SMURG_SESSION_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())?;
    let socket = std::env::var_os("SMURG_SOCKET").filter(|s| !s.is_empty())?;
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
        Auth::Session {
            session: session.parse().ok()?,
            token,
        },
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
