//! `smurg-test-claude`: a stand-in for the Claude Code CLI in tests. It never talks to a model.
//!
//! It takes `--plugin-dir <dir>`, `--name <title>` (or `--name=<title>`, as the daemon passes it) and a first prompt (after `--`, or positional),
//! loads `<dir>/hooks/hooks.json` and runs the hook commands the way Claude Code does: each command
//! with its `args`, the hook JSON on stdin (`session_id`, `hook_event_name`, `cwd`, …), the JSON it
//! prints read back. `SessionStart` runs at start; every submitted prompt runs `UserPromptSubmit`, a
//! scripted turn, then `Stop`; a `Stop` answer with `hookSpecificOutput.additionalContext` runs another
//! turn with that text (and `stop_hook_active: true`).
//!
//! A turn is scripted by the prompt text, line by line:
//! - `run: <shell command>` runs the command (with `PreToolUse`/`PostToolUse` around it) and prints its
//!   output; after a `smurg check…` command, every body line `| reply: <text>` of a printed mail is
//!   answered with `smurg reply --id <that mail> --body <text>`;
//! - `task-done: <outcome> <text>` runs `smurg task done` for the task id found in the prompt;
//! - `exit-now` exits the process;
//! - `hook: <Event> [<notification_type>]` runs that hook alone (for example `hook: PermissionRequest`);
//! - `hold: <seconds>` waits without output and without hooks;
//! - `cpr` writes a Cursor Position Report query and waits for the terminal's answer (`[cpr] …`);
//! - any text containing `Run: smurg check` runs `smurg check` (with the same reply handling).
//!
//! Input is read typed (Enter submits) or as a bracketed paste (`ESC[200~ … ESC[201~`) followed by
//! Enter; Ctrl-C and Ctrl-U clear the line. `FAKE_CLAUDE_NO_HOOKS=1`, or a first prompt that is exactly
//! `no-hooks`, runs no hooks at all (a session that stays `starting`). A first prompt `da-at-start` asks
//! the terminal for its device attributes before anything else and waits for the answer.
//!
//! What Claude Code shows around its prompt, for the daemon's reading of the screen:
//! - a first prompt `trust-first` shows a question like Claude Code's folder trust question before the
//!   session starts (no hook has run yet) and goes on at Enter;
//! - a first prompt `boxed`, or the typed command `/menu`, turns on the input box: whenever the fake
//!   waits for input it draws a rule, the prompt mark with the typed text, and a rule, as Claude Code
//!   does;
//! - the typed command `/menu` (no hook runs, as for Claude Code's own commands) shows a menu in place
//!   of the box; Escape closes it.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

struct Fake {
    hooks: HashMap<String, Vec<(String, Vec<String>)>>,
    no_hooks: bool,
    session_id: String,
    cwd: String,
}

fn out(text: &str) {
    let mut o = std::io::stdout();
    let _ = o.write_all(text.replace('\n', "\r\n").as_bytes());
    let _ = o.flush();
}

/// Claude Code's input box with `line` in it.
fn draw_box(line: &str) {
    let rule = "\u{2500}".repeat(40);
    out(&format!(
        "\n{rule}\n\u{276f}\u{a0}{line}\n{rule}\n  fake status line\n"
    ));
}

/// A question shown before the session starts; any keys, then Enter, answer it.
fn ask_before_start() {
    out("\n Accessing workspace:\n\n \u{276f} No, exit\n   Yes, I trust this folder\n\n Enter to confirm\n");
    let mut input = std::io::stdin();
    let mut b = [0u8; 1];
    while let Ok(1) = input.read(&mut b) {
        if b[0] == b'\r' || b[0] == b'\n' {
            break;
        }
    }
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

impl Fake {
    fn hook(&self, event: &str, extra: Value) -> Option<Value> {
        if self.no_hooks {
            return None;
        }
        let mut input = json!({
            "session_id": self.session_id,
            "hook_event_name": event,
            "cwd": self.cwd,
            "transcript_path": "/dev/null",
        });
        if let (Some(m), Value::Object(e)) = (input.as_object_mut(), extra) {
            m.extend(e);
        }
        let mut answer = None;
        for (cmd, args) in self.hooks.get(event).into_iter().flatten() {
            let child = Command::new(cmd)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut child) = child else { continue };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(input.to_string().as_bytes());
            }
            let Ok(o) = child.wait_with_output() else { continue };
            if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
                answer = Some(v);
            }
        }
        answer
    }

    fn submit(&self, text: &str) {
        out(&format!("\n[prompt] {text}\n"));
        self.hook("UserPromptSubmit", json!({ "prompt": text }));
        self.turn(text, text);
        let mut active = false;
        for _ in 0..5 {
            let ans = self.hook("Stop", json!({ "stop_hook_active": active }));
            let ctx = ans
                .as_ref()
                .and_then(|v| v.get("hookSpecificOutput"))
                .and_then(|h| h.get("additionalContext"))
                .and_then(|c| c.as_str())
                .map(str::to_string);
            match ctx {
                Some(c) => {
                    out(&format!("[stop-context] {c}\n"));
                    self.turn(&c, &c);
                    active = true;
                }
                None => break,
            }
        }
        out("[idle]\n");
    }

    fn turn(&self, text: &str, whole: &str) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(cmd) = line.strip_prefix("run: ") {
                self.tool(cmd);
            } else if let Some(rest) = line.strip_prefix("hook: ") {
                let mut it = rest.split_whitespace();
                let event = it.next().unwrap_or("Notification");
                let extra = match it.next() {
                    Some(t) => json!({ "notification_type": t, "tool_name": "Bash" }),
                    None => json!({ "tool_name": "Bash" }),
                };
                self.hook(event, extra);
            } else if let Some(secs) = line.strip_prefix("hold: ") {
                let secs: u64 = secs.trim().parse().unwrap_or(1);
                std::thread::sleep(std::time::Duration::from_secs(secs));
            } else if line == "cpr" {
                // a terminal query: blocks until the terminal answers
                out(&format!("[cpr] {}\n", query("\x1b[6n", b'R')));
            } else if line == "exit-now" {
                out("[exiting]\n");
                std::process::exit(0);
            } else if let Some(rest) = line.strip_prefix("task-done: ") {
                let (outcome, body) = rest.split_once(' ').unwrap_or((rest, "done"));
                if let Some(id) = find_task_id(whole) {
                    self.tool(&format!(
                        "smurg task done --id {id} --outcome {outcome} --body {}",
                        quote(body)
                    ));
                }
            }
        }
        if text.contains("Run: smurg check") {
            self.tool("smurg check");
        }
    }

    fn tool(&self, cmd: &str) {
        self.hook(
            "PreToolUse",
            json!({ "tool_name": "Bash", "tool_input": { "command": cmd } }),
        );
        out(&format!("$ {cmd}\n"));
        let o = shell(cmd).stdin(Stdio::null()).output();
        let text = match o {
            Ok(o) => format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(e) => format!("cannot run: {e}\n"),
        };
        out(&text);
        self.hook(
            "PostToolUse",
            json!({ "tool_name": "Bash", "tool_input": { "command": cmd } }),
        );
        if cmd.starts_with("smurg check") {
            let mut id: Option<String> = None;
            for line in text.lines() {
                if let Some(i) = line.strip_prefix("Id: ") {
                    id = Some(i.trim().to_string());
                } else if let (Some(r), Some(i)) = (
                    line.strip_prefix("| reply: ")
                        .or_else(|| line.strip_prefix("reply: ")),
                    &id,
                ) {
                    self.tool(&format!("smurg reply --id {i} --body {}", quote(r.trim())));
                }
            }
        }
    }
}

/// The command line `cmd` as a shell runs it.
#[cfg(unix)]
fn shell(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    c
}

/// The command line `cmd`, run without a shell: Windows has no `sh` of its own. Its words are
/// split the way `sh` splits the plain command lines of the tests (blanks, `'…'` and `"…"`).
#[cfg(not(unix))]
fn shell(cmd: &str) -> Command {
    let mut words = words(cmd).into_iter();
    let mut c = Command::new(words.next().unwrap_or_default());
    c.args(words);
    c
}

/// The words of a plain command line: split at blanks, with `'…'` and `"…"` kept whole.
#[cfg_attr(unix, allow(dead_code))]
fn words(line: &str) -> Vec<String> {
    let mut all = Vec::new();
    let mut word = String::new();
    let mut open = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                open = true;
            }
            None if c.is_whitespace() => {
                if open || !word.is_empty() {
                    all.push(std::mem::take(&mut word));
                }
                open = false;
            }
            None => word.push(c),
        }
    }
    if open || !word.is_empty() {
        all.push(word);
    }
    all
}

/// Writes a terminal query and reads the answer up to its final byte (blocking, like a real program).
fn query(q: &str, last: u8) -> String {
    let mut o = std::io::stdout();
    let _ = o.write_all(q.as_bytes());
    let _ = o.flush();
    let mut got = Vec::new();
    let mut b = [0u8; 1];
    while std::io::stdin().read(&mut b).is_ok_and(|n| n == 1) {
        got.push(b[0]);
        if b[0] == last {
            break;
        }
    }
    String::from_utf8_lossy(&got).replace('\x1b', "ESC")
}

fn find_task_id(text: &str) -> Option<String> {
    let b = text.as_bytes();
    (0..b.len().saturating_sub(17)).find_map(|i| {
        let cand = &text.get(i..i + 18)?;
        let ok = cand.starts_with("t_")
            && cand[2..]
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
        ok.then(|| cand.to_string())
    })
}

fn load_hooks(dir: &str) -> HashMap<String, Vec<(String, Vec<String>)>> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(format!("{dir}/hooks/hooks.json")) else {
        return map;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return map;
    };
    let Some(events) = v.get("hooks").and_then(|h| h.as_object()) else {
        return map;
    };
    for (event, groups) in events {
        let mut cmds = Vec::new();
        for g in groups.as_array().into_iter().flatten() {
            for h in g.get("hooks").and_then(|h| h.as_array()).into_iter().flatten() {
                let Some(cmd) = h.get("command").and_then(|c| c.as_str()) else {
                    continue;
                };
                let args = h
                    .get("args")
                    .and_then(|a| a.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                cmds.push((cmd.to_string(), args));
            }
        }
        map.insert(event.clone(), cmds);
    }
    map
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut plugin_dir = String::new();
    let mut name = String::new();
    let mut prompt: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--plugin-dir" => plugin_dir = args.next().unwrap_or_default(),
            "--name" => name = args.next().unwrap_or_default(),
            // The daemon passes the title as one argument, `--name=<title>`, like Claude Code takes it.
            other if other.starts_with("--name=") => {
                name = other.trim_start_matches("--name=").to_string();
            }
            other if other.starts_with("--plugin-dir=") => {
                plugin_dir = other.trim_start_matches("--plugin-dir=").to_string();
            }
            "--" => {
                prompt = args.next();
                break;
            }
            other => prompt = Some(other.to_string()),
        }
    }
    let fake = Fake {
        hooks: load_hooks(&plugin_dir),
        no_hooks: std::env::var("FAKE_CLAUDE_NO_HOOKS").is_ok_and(|v| v == "1")
            || prompt.as_deref() == Some("no-hooks"),
        session_id: format!("fake-{}", std::process::id()),
        cwd: std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    // Raw mode, as an agent's interface has it.
    #[cfg(unix)]
    {
        let stdin = std::io::stdin();
        if let Ok(mut raw) = rustix::termios::tcgetattr(&stdin) {
            raw.make_raw();
            let _ = rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &raw);
        }
    }
    // The same on Windows: keys come one by one, without an echo, and as the escape sequences of a
    // terminal (which is how an agent's interface reads a paste there too); the output's escape
    // sequences are the terminal's to read.
    #[cfg(windows)]
    {
        use winapi_util::console::{mode, set_mode};
        const PROCESSED_INPUT: u32 = 0x1;
        const LINE_INPUT: u32 = 0x2;
        const ECHO_INPUT: u32 = 0x4;
        const VIRTUAL_TERMINAL_INPUT: u32 = 0x200;
        const VIRTUAL_TERMINAL_PROCESSING: u32 = 0x4;
        if let Ok(m) = mode(std::io::stdin()) {
            let raw = (m & !(PROCESSED_INPUT | LINE_INPUT | ECHO_INPUT)) | VIRTUAL_TERMINAL_INPUT;
            let _ = set_mode(std::io::stdin(), raw);
        }
        if let Ok(m) = mode(std::io::stdout()) {
            let _ = set_mode(std::io::stdout(), m | VIRTUAL_TERMINAL_PROCESSING);
        }
    }
    out("\x1b[?2004h");
    if prompt.as_deref() == Some("da-at-start") {
        // like a program that asks for the device attributes before it shows anything
        let a = query("\x1b[c", b'c');
        out(&format!("[da] {a}\n"));
        prompt = None;
    }
    let mut boxed = false;
    match prompt.as_deref() {
        Some("trust-first") => {
            ask_before_start();
            prompt = None;
        }
        Some("boxed") => {
            boxed = true;
            prompt = None;
        }
        _ => {}
    }
    out(&format!("fake-claude ready ({name})\n"));
    fake.hook("SessionStart", json!({ "source": "startup" }));
    if let Some(p) = prompt.filter(|p| p != "no-hooks") {
        fake.submit(&p);
    } else {
        out("[idle]\n");
    }
    if boxed {
        draw_box("");
    }
    let mut pending: Vec<u8> = Vec::new();
    let mut line = String::new();
    let mut in_paste = false;
    let mut in_menu = false;
    let mut buf = [0u8; 4096];
    let mut input = std::io::stdin();
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        loop {
            if pending.is_empty() {
                break;
            }
            if in_menu {
                // Escape alone closes the menu; every other key (an arrow is three bytes) moves in it.
                let b = pending.remove(0);
                if b == 0x1b && pending.is_empty() {
                    in_menu = false;
                    out("[menu closed]\n");
                    draw_box("");
                } else if b == 0x1b {
                    pending.drain(..pending.len().min(2));
                }
                continue;
            }
            if pending.starts_with(PASTE_START) {
                in_paste = true;
                pending.drain(..PASTE_START.len());
                continue;
            }
            if pending.starts_with(PASTE_END) {
                in_paste = false;
                pending.drain(..PASTE_END.len());
                continue;
            }
            if pending[0] == 0x1b && (PASTE_START.starts_with(&pending) || PASTE_END.starts_with(&pending)) {
                break; // an incomplete marker: wait for more bytes
            }
            let b = pending.remove(0);
            match b {
                b'\r' | b'\n' if in_paste => line.push('\n'),
                b'\r' | b'\n' => {
                    let text = std::mem::take(&mut line);
                    if text.trim() == "/menu" {
                        boxed = true;
                        in_menu = true;
                        out("\n [menu]\n \u{276f} one\n   two\n Esc to close\n");
                        continue;
                    }
                    if !text.trim().is_empty() {
                        fake.submit(&text);
                    }
                    if boxed {
                        draw_box("");
                    }
                }
                0x7f | 0x08 => {
                    line.pop();
                    if boxed {
                        draw_box(&line);
                    }
                }
                0x03 | 0x15 => {
                    line.clear();
                    if boxed {
                        draw_box("");
                    }
                }
                b => {
                    line.push(b as char);
                    if boxed && !in_paste {
                        draw_box(&line);
                    } else if !in_paste {
                        out(&(b as char).to_string());
                    }
                }
            }
        }
    }
}
