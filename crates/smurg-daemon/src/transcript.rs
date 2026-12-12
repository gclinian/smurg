//! What a registered session said and did (section 7a), read for its owner from the conversation file
//! its Claude Code keeps (`transcript_path` of its hooks): a file of JSON lines that only grows.
//!
//! The reader keeps nothing between calls: a call names the byte its last answer ended at
//! ([`TranscriptCursor`]) and gets the lines after it. The first call gets the end of the conversation
//! only. Lines of the kinds `user` and `assistant` become items; every other line (attachments, the
//! requests to the model, summaries, a subagent's own conversation, thinking) is passed over. The file
//! is another program's and its form is not promised: a line that does not read as expected is left
//! out, never an error.

use serde::Deserialize;
use smurg_proto::local::{
    SessionTranscriptResult, TRANSCRIPT_ITEMS_MAX, TRANSCRIPT_TEXT_MAX, TranscriptCursor, TranscriptItem,
    TranscriptKind,
};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How much of the file's end the first read looks at; when that holds too little (long lines of
/// other kinds), the next size.
const TAILS: [u64; 2] = [2 * 1024 * 1024, 24 * 1024 * 1024];
/// A first read is content with this many items.
const TAIL_ENOUGH: usize = 30;
/// A longer line is passed over unread (a request to the model with its whole context).
const LINE_MAX: usize = 4 * 1024 * 1024;
/// The most text one answer carries, in bytes.
const ANSWER_MAX: usize = 256 * 1024;
/// The most one call reads past its start when it goes on from a cursor.
const READ_MAX: u64 = 32 * 1024 * 1024;
/// The longest input of a tool call and the longest start of a tool's result, in bytes.
const TOOL_TEXT_MAX: usize = 2 * 1024;

/// The path a hook gave as its conversation file, when it can be one: absolute and `*.jsonl`.
pub(crate) fn acceptable(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    (path.len() <= 4096
        && p.is_absolute()
        && p.extension().is_some_and(|e| e == "jsonl")
        && p.file_stem().is_some_and(|s| !s.is_empty()))
    .then(|| p.to_path_buf())
}

/// Reads the conversation file after `after`, or its end. Blocking: call it from `spawn_blocking`.
/// The answer's `prompts` and `listens` are the caller's to fill in.
pub(crate) fn read(
    path: &Path,
    after: Option<&TranscriptCursor>,
) -> std::io::Result<SessionTranscriptResult> {
    let conversation = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        // Claude Code makes the file with the conversation's first line: nothing was said yet.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SessionTranscriptResult {
                cursor: Some(TranscriptCursor {
                    conversation,
                    offset: 0,
                }),
                reset: true,
                ..Default::default()
            });
        }
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let len = meta.len();
    if let Some(a) = after.filter(|a| a.conversation == conversation && a.offset <= len) {
        let mut out = Collected::new(false);
        let limit = len.min(a.offset.saturating_add(READ_MAX));
        let end = scan(&mut file, a.offset, limit, false, &mut out)?;
        return Ok(SessionTranscriptResult {
            items: out.items.into(),
            cursor: Some(TranscriptCursor {
                conversation,
                offset: end,
            }),
            more: out.full || limit < len,
            ..Default::default()
        });
    }
    // The end of the conversation: the last items of the file's tail.
    let mut best: Option<(Collected, u64, u64)> = None;
    for tail in TAILS {
        let start = len.saturating_sub(tail);
        let mut out = Collected::new(true);
        let end = scan(&mut file, start, len, start > 0, &mut out)?;
        let enough = out.items.len() >= TAIL_ENOUGH || start == 0;
        best = Some((out, start, end));
        if enough {
            break;
        }
    }
    let (out, start, end) = best.unwrap_or((Collected::new(true), 0, 0));
    Ok(SessionTranscriptResult {
        earlier: start > 0 || out.dropped,
        items: out.items.into(),
        cursor: Some(TranscriptCursor {
            conversation,
            offset: end,
        }),
        reset: true,
        ..Default::default()
    })
}

/// The items of one read, within the answer's limits.
struct Collected {
    items: VecDeque<TranscriptItem>,
    bytes: usize,
    /// Keep the last items (the first read) instead of the first ones.
    last: bool,
    /// Without `last`: the limits are reached, the read stops.
    full: bool,
    /// With `last`: older items were dropped for newer ones.
    dropped: bool,
}

impl Collected {
    fn new(last: bool) -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
            last,
            full: false,
            dropped: false,
        }
    }

    fn push(&mut self, item: TranscriptItem) {
        self.bytes += item.text.len();
        self.items.push_back(item);
        if self.last {
            while self.items.len() > TRANSCRIPT_ITEMS_MAX || (self.bytes > ANSWER_MAX && self.items.len() > 1)
            {
                if let Some(old) = self.items.pop_front() {
                    self.bytes -= old.text.len();
                    self.dropped = true;
                }
            }
        } else if self.items.len() >= TRANSCRIPT_ITEMS_MAX || self.bytes >= ANSWER_MAX {
            self.full = true;
        }
    }
}

/// Reads the whole lines between `start` and `end` into `out` and answers the byte after the last
/// line it took. With `skip_first` the read starts inside a line: what is left of it is passed over.
/// A line without its newline (Claude Code is still writing it) is left for the next call.
fn scan(
    file: &mut std::fs::File,
    start: u64,
    end: u64,
    skip_first: bool,
    out: &mut Collected,
) -> std::io::Result<u64> {
    file.seek(SeekFrom::Start(start))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file.take(end.saturating_sub(start)));
    let mut at = start;
    let mut line: Vec<u8> = Vec::new();
    let mut skip = skip_first;
    loop {
        line.clear();
        let mut long = false;
        let mut whole = false;
        let mut taken: u64 = 0;
        // One line, however long it is, without keeping more than `LINE_MAX` of it.
        loop {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                break;
            }
            let (n, done) = match buf.iter().position(|b| *b == b'\n') {
                Some(i) => (i + 1, true),
                None => (buf.len(), false),
            };
            if !long && !skip {
                if line.len() + n > LINE_MAX {
                    long = true;
                    line.clear();
                } else {
                    line.extend_from_slice(buf.get(..n).unwrap_or_default());
                }
            }
            reader.consume(n);
            taken += n as u64;
            if done {
                whole = true;
                break;
            }
        }
        if !whole {
            return Ok(at);
        }
        at += taken;
        if skip {
            skip = false;
            continue;
        }
        if !long {
            for item in items_of(&line) {
                out.push(item);
            }
        }
        if out.full {
            return Ok(at);
        }
    }
}

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(rename = "type", borrow)]
    ty: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Line {
    #[serde(default, rename = "isSidechain")]
    sidechain: bool,
    #[serde(default, rename = "isMeta")]
    meta: bool,
    #[serde(default, rename = "isCompactSummary")]
    summary: bool,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: serde_json::Value,
}

/// The items of one line of the file; none for a line of another kind or form.
fn items_of(line: &[u8]) -> Vec<TranscriptItem> {
    // The kind first, without building the line's value: most lines are of other kinds, some of them long.
    let Ok(head) = serde_json::from_slice::<Head>(line) else {
        return Vec::new();
    };
    let assistant = match head.ty.as_deref() {
        Some("user") => false,
        Some("assistant") => true,
        _ => return Vec::new(),
    };
    let Ok(l) = serde_json::from_slice::<Line>(line) else {
        return Vec::new();
    };
    if l.sidechain || l.meta || l.summary {
        return Vec::new();
    }
    let Some(content) = l.message.map(|m| m.content) else {
        return Vec::new();
    };
    let time = l.timestamp.filter(|t| t.len() <= 40);
    let mut out = Vec::new();
    let mut add = |kind: TranscriptKind, text: &str, max: usize, tool: Option<String>, error: bool| {
        let text = text.trim();
        if text.is_empty() && kind != TranscriptKind::ToolUse {
            return;
        }
        let (text, cut) = cut_text(text, max);
        out.push(TranscriptItem {
            kind,
            text,
            tool,
            error,
            time: time.clone(),
            cut,
        });
    };
    let said = if assistant {
        TranscriptKind::Assistant
    } else {
        TranscriptKind::User
    };
    match content {
        serde_json::Value::String(text) => {
            if assistant {
                add(said, &text, TRANSCRIPT_TEXT_MAX, None, false);
            } else if let Some((kind, text)) = typed(&text) {
                add(kind, &text, TRANSCRIPT_TEXT_MAX, None, false);
            }
        }
        serde_json::Value::Array(blocks) => {
            for b in blocks {
                match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        let text = b.get("text").and_then(|t| t.as_str()).unwrap_or_default();
                        if assistant {
                            add(said, text, TRANSCRIPT_TEXT_MAX, None, false);
                        } else if let Some((kind, text)) = typed(text) {
                            add(kind, &text, TRANSCRIPT_TEXT_MAX, None, false);
                        }
                    }
                    Some("tool_use") if assistant => {
                        let name = b.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
                        let name: String = name.chars().take(80).collect();
                        let input = b.get("input").map(tool_input).unwrap_or_default();
                        add(TranscriptKind::ToolUse, &input, TOOL_TEXT_MAX, Some(name), false);
                    }
                    Some("tool_result") if !assistant => {
                        let error = b.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false);
                        let text = result_text(b.get("content"));
                        add(TranscriptKind::ToolResult, &text, TOOL_TEXT_MAX, None, error);
                    }
                    Some("image") if !assistant => add(said, "[image]", TRANSCRIPT_TEXT_MAX, None, false),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out
}

/// What a `user` text is for the reader: what the person typed, a command's output, or nothing (a
/// note Claude Code or a hook put there for the model).
fn typed(text: &str) -> Option<(TranscriptKind, String)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    // A slash command: its name and what was given to it.
    if let Some(name) = between(t, "<command-name>", "</command-name>") {
        let args = between(t, "<command-args>", "</command-args>").unwrap_or_default();
        return Some((TranscriptKind::User, format!("{} {}", name.trim(), args.trim())));
    }
    for tag in [
        "local-command-stdout",
        "local-command-stderr",
        "bash-stdout",
        "bash-stderr",
    ] {
        if t.starts_with(&format!("<{tag}>")) {
            let inner = between(t, &format!("<{tag}>"), &format!("</{tag}>")).unwrap_or_default();
            return Some((TranscriptKind::ToolResult, inner.to_string()));
        }
    }
    if let Some(cmd) = between(t, "<bash-input>", "</bash-input>") {
        return Some((TranscriptKind::User, format!("! {}", cmd.trim())));
    }
    // Notes for the model, not typed by the person.
    for tag in [
        "<system-reminder>",
        "<local-command-caveat>",
        "<task-notification>",
        "<user-prompt-submit-hook>",
    ] {
        if t.starts_with(tag) {
            return None;
        }
    }
    Some((TranscriptKind::User, t.to_string()))
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let from = text.find(open)? + open.len();
    let rest = text.get(from..)?;
    let to = rest.find(close)?;
    rest.get(..to)
}

/// A tool call's input in short: the one value that says what it does when the tool has one, else
/// the input as JSON.
fn tool_input(input: &serde_json::Value) -> String {
    if let Some(o) = input.as_object() {
        for key in [
            "command",
            "file_path",
            "pattern",
            "url",
            "query",
            "description",
            "prompt",
            "skill",
        ] {
            if let Some(v) = o.get(key).and_then(|v| v.as_str()) {
                return v.to_string();
            }
        }
        if o.is_empty() {
            return String::new();
        }
    }
    input.to_string()
}

/// The text of a tool's result: a string, or the text blocks of a list.
fn result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(blocks)) => {
            let mut out = String::new();
            for b in blocks {
                let part = match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => b.get("text").and_then(|t| t.as_str()).unwrap_or_default(),
                    Some("image") => "[image]",
                    _ => "",
                };
                if !part.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(part);
                }
                if out.len() > TOOL_TEXT_MAX * 2 {
                    break;
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// `text` within `max` bytes, cut at a character.
fn cut_text(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or_default().to_string(), true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Write;

    fn user(text: &str) -> String {
        serde_json::json!({"type": "user", "timestamp": "2026-01-02T03:04:05.000Z",
            "message": {"role": "user", "content": text}})
        .to_string()
    }

    fn says(text: &str) -> String {
        serde_json::json!({"type": "assistant", "timestamp": "2026-01-02T03:04:06.000Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    fn file(dir: &Path, lines: &[String]) -> PathBuf {
        let p = dir.join("0f0e0d0c-conversation.jsonl");
        let mut f = std::fs::File::create(&p).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        p
    }

    fn texts(r: &SessionTranscriptResult) -> Vec<&str> {
        r.items.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn the_first_read_is_the_end_and_the_next_goes_on_from_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let p = file(dir.path(), &[user("build it"), says("done")]);
        let first = read(&p, None).unwrap();
        assert!(first.reset && !first.earlier && !first.more);
        assert_eq!(texts(&first), ["build it", "done"]);
        assert_eq!(first.items[0].kind, TranscriptKind::User);
        assert_eq!(first.items[1].kind, TranscriptKind::Assistant);
        assert_eq!(first.items[0].time.as_deref(), Some("2026-01-02T03:04:05.000Z"));
        let cursor = first.cursor.unwrap();
        assert_eq!(cursor.conversation, "0f0e0d0c-conversation");
        assert_eq!(cursor.offset, std::fs::metadata(&p).unwrap().len());

        let again = read(&p, Some(&cursor)).unwrap();
        assert!(again.items.is_empty() && !again.reset);
        assert_eq!(again.cursor.as_ref(), Some(&cursor));

        // A line Claude Code is still writing is left for the next read.
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "{}", says("one more")).unwrap();
        let half = says("half written");
        write!(f, "{}", &half[..half.len() / 2]).unwrap();
        let next = read(&p, Some(&cursor)).unwrap();
        assert_eq!(texts(&next), ["one more"]);
        let c2 = next.cursor.unwrap();
        writeln!(f, "{}", &half[half.len() / 2..]).unwrap();
        assert_eq!(texts(&read(&p, Some(&c2)).unwrap()), ["half written"]);
    }

    #[test]
    fn another_conversation_or_a_shorter_file_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = file(dir.path(), &[user("a"), says("b")]);
        let other = TranscriptCursor {
            conversation: "another".into(),
            offset: 3,
        };
        let r = read(&p, Some(&other)).unwrap();
        assert!(r.reset);
        assert_eq!(texts(&r), ["a", "b"]);
        let beyond = TranscriptCursor {
            conversation: "0f0e0d0c-conversation".into(),
            offset: 1 << 40,
        };
        assert!(read(&p, Some(&beyond)).unwrap().reset);
        // No file yet: nothing was said, and the first line is read from the start.
        let none = read(&dir.path().join("none.jsonl"), None).unwrap();
        assert!(none.reset && none.items.is_empty());
        assert_eq!(none.cursor.unwrap().offset, 0);
        assert!(read(dir.path(), None).is_err());
    }

    #[test]
    fn only_what_was_said_and_done_becomes_items() {
        let dir = tempfile::tempdir().unwrap();
        let lines = vec![
            serde_json::json!({"type": "attachment", "message": {"content": "not shown"}}).to_string(),
            "not json at all".to_string(),
            serde_json::json!({"type": "user", "isMeta": true, "message": {"content": "a caveat"}}).to_string(),
            serde_json::json!({"type": "user", "isSidechain": true, "message": {"content": "a subagent's"}})
                .to_string(),
            user("<system-reminder>for the model</system-reminder>"),
            user("<command-name>/clear</command-name><command-message>clear</command-message><command-args></command-args>"),
            user("<local-command-stdout>cleared</local-command-stdout>"),
            serde_json::json!({"type": "assistant", "message": {"content": [
                {"type": "thinking", "thinking": "hidden"},
                {"type": "text", "text": "I run it."},
                {"type": "tool_use", "name": "Bash", "input": {"command": "cargo test", "description": "tests"}},
                {"type": "tool_use", "name": "Odd", "input": {"n": 1}},
            ]}})
            .to_string(),
            serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "content": "ok: 3 passed", "is_error": false},
                {"type": "tool_result", "content": [{"type": "text", "text": "no such file"}], "is_error": true},
            ]}})
            .to_string(),
        ];
        let p = file(dir.path(), &lines);
        let r = read(&p, None).unwrap();
        let got: Vec<(TranscriptKind, &str, Option<&str>, bool)> = r
            .items
            .iter()
            .map(|i| (i.kind, i.text.as_str(), i.tool.as_deref(), i.error))
            .collect();
        assert_eq!(
            got,
            [
                (TranscriptKind::User, "/clear", None, false),
                (TranscriptKind::ToolResult, "cleared", None, false),
                (TranscriptKind::Assistant, "I run it.", None, false),
                (TranscriptKind::ToolUse, "cargo test", Some("Bash"), false),
                (TranscriptKind::ToolUse, "{\"n\":1}", Some("Odd"), false),
                (TranscriptKind::ToolResult, "ok: 3 passed", None, false),
                (TranscriptKind::ToolResult, "no such file", None, true),
            ]
        );
    }

    #[test]
    fn long_texts_are_cut_and_long_answers_come_in_parts() {
        let dir = tempfile::tempdir().unwrap();
        let long = "é".repeat(TRANSCRIPT_TEXT_MAX);
        let mut lines = vec![says(&long)];
        for i in 0..(TRANSCRIPT_ITEMS_MAX + 50) {
            lines.push(says(&format!("line {i}")));
        }
        let p = file(dir.path(), &lines);
        // From the start: the first part, then the rest.
        let start = TranscriptCursor {
            conversation: "0f0e0d0c-conversation".into(),
            offset: 0,
        };
        let a = read(&p, Some(&start)).unwrap();
        assert!(a.more && !a.reset);
        assert_eq!(a.items.len(), TRANSCRIPT_ITEMS_MAX);
        assert!(a.items[0].cut && a.items[0].text.len() <= TRANSCRIPT_TEXT_MAX);
        assert!(a.items[0].text.chars().all(|c| c == 'é'));
        let b = read(&p, a.cursor.as_ref()).unwrap();
        assert!(!b.more);
        assert_eq!(b.items.len(), 51);
        assert_eq!(
            b.items.last().unwrap().text,
            format!("line {}", TRANSCRIPT_ITEMS_MAX + 49)
        );
        // The end: the last items, and a word that earlier ones exist.
        let end = read(&p, None).unwrap();
        assert!(end.reset && end.earlier);
        assert_eq!(end.items.len(), TRANSCRIPT_ITEMS_MAX);
        assert_eq!(
            end.items.last().unwrap().text,
            format!("line {}", TRANSCRIPT_ITEMS_MAX + 49)
        );
    }

    #[test]
    fn a_very_long_line_of_another_kind_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let blob =
            serde_json::json!({"type": "api-request-blob", "data": "x".repeat(LINE_MAX + 10)}).to_string();
        let p = file(dir.path(), &[user("before"), blob, says("after")]);
        let r = read(&p, None).unwrap();
        // The first tail starts inside the long line: the second one reaches the start of the file.
        assert_eq!(texts(&r), ["before", "after"]);
        assert!(!r.earlier);
    }

    #[test]
    fn a_path_must_look_like_a_conversation_file() {
        assert!(acceptable("/home/alex/.claude/projects/p/abc.jsonl").is_some());
        assert!(acceptable("relative/abc.jsonl").is_none());
        assert!(acceptable("/home/alex/.ssh/id_ed25519").is_none());
        assert!(acceptable("/home/alex/notes.json").is_none());
        assert!(acceptable("").is_none());
    }
}
