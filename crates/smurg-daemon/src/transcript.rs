//! What a registered session said and did (section 7a), read for its owner from the conversation file
//! its Claude Code keeps (`transcript_path` of its hooks): a file of JSON lines that only grows.
//!
//! The reader keeps nothing between calls: a call names the byte its last answer ended at
//! ([`TranscriptCursor`]) and gets the lines after it. The first call gets the end of the conversation
//! only. Lines of the kinds `user` and `assistant` become items; every other line (attachments, the
//! requests to the model, summaries, a subagent's own conversation, thinking) is passed over. The file
//! is another program's and its form is not promised: a line that does not read as expected is left
//! out, never an error.
//!
//! Each agent keeps its own form (section 7b), read by its own parser into the same items; the
//! cursor, the limits and the reading are shared:
//! - Claude Code: `user` and `assistant` lines ([`claude_items`]);
//! - Codex: its rollout file, `response_item` lines of a `message` of role `user` or `assistant`, a
//!   `function_call` and its output ([`codex_items`]);
//! - Antigravity: `transcript.jsonl`, `USER_INPUT` and `PLANNER_RESPONSE` steps and steps that carry a
//!   tool call or a tool's result ([`agy_items`]).

use serde::Deserialize;
use smurg_proto::local::{
    PROMPT_KEEP, PROMPT_MAX_BYTES, PROMPT_QUEUE_MAX, SessionPromptResult, SessionTranscriptResult,
    TRANSCRIPT_ITEMS_MAX, TRANSCRIPT_TEXT_MAX, TranscriptCursor, TranscriptItem, TranscriptKind,
    is_prompt_note, wake_note,
};
use smurg_proto::types::AgentKind;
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

/// A conversation another machine sent (`PeerRes::Transcript`, section 7a), made safe to pass to the
/// app: at most [`TRANSCRIPT_ITEMS_MAX`] items (the last), and an item, a prompt or a writer's name
/// that is too long or holds control characters other than newline and tab is left out (text another
/// member's machine sends is checked where it enters, section 3).
pub(crate) fn checked_remote(mut r: SessionTranscriptResult) -> SessionTranscriptResult {
    use smurg_proto::types::{MAX_LINE_CHARS, is_clean_line, is_clean_text};
    if r.items.len() > TRANSCRIPT_ITEMS_MAX {
        r.items.drain(..r.items.len() - TRANSCRIPT_ITEMS_MAX);
    }
    r.items.retain(|i| {
        i.text.len() <= TRANSCRIPT_TEXT_MAX + 16
            && is_clean_text(&i.text)
            && i.tool.as_deref().is_none_or(|t| is_clean_line(t, MAX_LINE_CHARS))
            && i.time.as_deref().is_none_or(|t| is_clean_line(t, 64))
    });
    if r.cursor
        .as_ref()
        .is_some_and(|c| !is_clean_line(&c.conversation, 256))
    {
        r.cursor = None;
    }
    let checked = checked_prompts(SessionPromptResult {
        prompts: std::mem::take(&mut r.prompts),
        listens: r.listens,
    });
    r.prompts = checked.prompts;
    r
}

/// The prompts another machine sent (`PeerRes::Prompts`), as [`checked_remote`] checks them: at most
/// [`PROMPT_KEEP`] and [`PROMPT_QUEUE_MAX`] more (the last), each at most [`PROMPT_MAX_BYTES`].
pub(crate) fn checked_prompts(mut r: SessionPromptResult) -> SessionPromptResult {
    use smurg_proto::types::{MAX_LINE_CHARS, is_clean_line, is_clean_text};
    let max = PROMPT_KEEP + PROMPT_QUEUE_MAX;
    if r.prompts.len() > max {
        r.prompts.drain(..r.prompts.len() - max);
    }
    r.prompts.retain(|p| {
        p.text.len() <= PROMPT_MAX_BYTES
            && is_clean_text(&p.text)
            && p.from
                .as_ref()
                .is_none_or(|a| is_clean_line(&a.name, MAX_LINE_CHARS))
    });
    r
}

/// The path a hook gave as its conversation file, when it can be one: absolute and `*.jsonl`.
pub(crate) fn acceptable(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    (path.len() <= 4096
        && p.is_absolute()
        && p.extension().is_some_and(|e| e == "jsonl")
        && p.file_stem().is_some_and(|s| !s.is_empty()))
    .then(|| p.to_path_buf())
}

/// Which conversation a file is ([`TranscriptCursor::conversation`]): its name without `.jsonl`. Every
/// conversation of Antigravity is a `transcript.jsonl` in a folder of its own
/// (`brain/<id>/.system_generated/logs/`): there it is the name of that folder.
fn conversation_of(agent: AgentKind, path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if agent == AgentKind::Antigravity
        && let Some(id) = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .and_then(Path::file_name)
    {
        return id.to_string_lossy().into_owned();
    }
    stem
}

/// Reads the conversation file of `agent` after `after`, or its end. Blocking: call it from
/// `spawn_blocking`. The answer's `prompts` and `listens` are the caller's to fill in.
pub(crate) fn read(
    agent: AgentKind,
    path: &Path,
    after: Option<&TranscriptCursor>,
) -> std::io::Result<SessionTranscriptResult> {
    let conversation = conversation_of(agent, path);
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
        let end = scan(agent, &mut file, a.offset, limit, false, &mut out)?;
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
        let end = scan(agent, &mut file, start, len, start > 0, &mut out)?;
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
    agent: AgentKind,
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
            for item in items_of(agent, &line) {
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
fn items_of(agent: AgentKind, line: &[u8]) -> Vec<TranscriptItem> {
    match agent {
        AgentKind::Claude => claude_items(line),
        AgentKind::Codex => codex_items(line),
        AgentKind::Antigravity => agy_items(line),
    }
}

/// Builds the items of one line: each text trimmed and cut, empty texts left out (but a tool call).
struct Items {
    out: Vec<TranscriptItem>,
    time: Option<String>,
}

impl Items {
    fn new(time: Option<String>) -> Self {
        Items {
            out: Vec::new(),
            time: time.filter(|t| t.len() <= 40),
        }
    }

    fn add(&mut self, kind: TranscriptKind, text: &str, max: usize, tool: Option<String>, error: bool) {
        let text = text.trim();
        if text.is_empty() && kind != TranscriptKind::ToolUse {
            return;
        }
        let (text, cut) = cut_text(text, max);
        self.out.push(TranscriptItem {
            kind,
            text,
            tool: tool.map(|n| n.chars().take(80).collect()),
            error,
            time: self.time.clone(),
            cut,
        });
    }

    fn said(&mut self, kind: TranscriptKind, text: &str) {
        self.add(kind, text, TRANSCRIPT_TEXT_MAX, None, false);
    }

    fn tool_use(&mut self, name: &str, input: &str) {
        self.add(
            TranscriptKind::ToolUse,
            input,
            TOOL_TEXT_MAX,
            Some(name.to_string()),
            false,
        );
    }

    fn tool_result(&mut self, text: &str, error: bool) {
        self.add(TranscriptKind::ToolResult, text, TOOL_TEXT_MAX, None, error);
    }
}

/// The items of one line of Codex's rollout file (`{timestamp, type, payload}`): only `response_item`
/// lines, of a `message` of role `user` or `assistant` (`developer` messages are instructions for
/// the model), a `function_call` (`name`, `arguments` as JSON text; a shell call shows its command),
/// a `custom_tool_call` (`name`, `input`) and their output. Reasoning, `event_msg`, `session_meta`,
/// `turn_context` and every other line are left out, and so is a user message that is only context
/// Codex put there (`<environment_context>`, the instructions of `AGENTS.md`).
fn codex_items(line: &[u8]) -> Vec<TranscriptItem> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Vec::new();
    };
    if v.get("type").and_then(|t| t.as_str()) != Some("response_item") {
        return Vec::new();
    }
    let Some(p) = v.get("payload") else {
        return Vec::new();
    };
    let s = |x: &serde_json::Value, k: &str| x.get(k).and_then(|t| t.as_str()).map(str::to_string);
    let mut items = Items::new(s(&v, "timestamp"));
    match p.get("type").and_then(|t| t.as_str()) {
        Some("message") => {
            let kind = match p.get("role").and_then(|r| r.as_str()) {
                Some("user") => TranscriptKind::User,
                Some("assistant") => TranscriptKind::Assistant,
                _ => return Vec::new(),
            };
            let texts: Vec<String> = match p.get("content") {
                Some(serde_json::Value::String(t)) => vec![t.clone()],
                Some(serde_json::Value::Array(parts)) => parts
                    .iter()
                    .filter(|b| {
                        matches!(
                            b.get("type").and_then(|t| t.as_str()),
                            Some("input_text" | "output_text" | "text")
                        )
                    })
                    .filter_map(|b| s(b, "text"))
                    .collect(),
                _ => Vec::new(),
            };
            for t in texts {
                if kind == TranscriptKind::User && (codex_context(&t) || smurg_note(&t)) {
                    continue;
                }
                items.said(kind, &t);
            }
        }
        Some("function_call") => {
            let name = s(p, "name").unwrap_or_else(|| "tool".to_string());
            let args = s(p, "arguments").unwrap_or_default();
            let input = match serde_json::from_str::<serde_json::Value>(&args) {
                Ok(a) => command_of(&a).unwrap_or_else(|| tool_input(&a)),
                Err(_) => args,
            };
            items.tool_use(&name, &input);
        }
        Some("custom_tool_call") => {
            let name = s(p, "name").unwrap_or_else(|| "tool".to_string());
            let input = s(p, "input").unwrap_or_default();
            items.tool_use(&name, &exec_command_of(&input).unwrap_or(input));
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            let (text, error) = codex_output(p.get("output"));
            items.tool_result(&text, error);
        }
        _ => {}
    }
    items.out
}

/// True for a user message of Codex that is context it put there for the model, not what was typed
/// (`<hook_prompt …>` is what a `Stop` hook said to go on, smurg's note about mail among them).
fn codex_context(text: &str) -> bool {
    let t = text.trim_start();
    [
        "<environment_context>",
        "<user_instructions>",
        "<permissions instructions>",
        "<INSTRUCTIONS>",
        "<turn_aborted>",
        "<hook_prompt",
        "# AGENTS.md instructions",
    ]
    .iter()
    .any(|tag| t.starts_with(tag))
}

/// True for a prompt that smurg put into a Codex (`codex queue`, section 7b), not its person: the
/// fixed note about unread mail, or the text that hands over what its owner wrote in the app (the
/// app shows that prompt by itself).
fn smurg_note(text: &str) -> bool {
    let t = text.trim();
    let wake = wake_note(0);
    let tail = wake.strip_prefix("You have 0").unwrap_or(&wake);
    is_prompt_note(t) || (t.starts_with("You have ") && t.ends_with(tail))
}

/// The shell command in the script of Codex's `exec` tool, when the script is one call of
/// `tools.exec_command({cmd:"…", …})`: the app then shows the command, not the script.
fn exec_command_of(script: &str) -> Option<String> {
    let rest = script.split_once("tools.exec_command({")?.1.trim_start();
    let rest = rest
        .strip_prefix("cmd:")
        .or_else(|| rest.strip_prefix("\"cmd\":"))?
        .trim_start();
    serde_json::Deserializer::from_str(rest)
        .into_iter::<String>()
        .next()?
        .ok()
        .filter(|c| !c.trim().is_empty())
}

/// The command of a shell call's arguments: `command` as a list (`["bash", "-lc", "<script>"]` shows the
/// script, another list its words) or as text, or `cmd`.
fn command_of(args: &serde_json::Value) -> Option<String> {
    match args.get("command").or_else(|| args.get("cmd"))? {
        serde_json::Value::String(c) => Some(c.clone()),
        serde_json::Value::Array(words) => {
            let words: Vec<&str> = words.iter().filter_map(|w| w.as_str()).collect();
            match words.as_slice() {
                [shell, flag, script]
                    if matches!(
                        *shell,
                        "bash" | "sh" | "zsh" | "/bin/bash" | "/bin/sh" | "/bin/zsh"
                    ) && matches!(*flag, "-c" | "-lc") =>
                {
                    Some((*script).to_string())
                }
                _ => Some(words.join(" ")),
            }
        }
        _ => None,
    }
}

/// The text of a Codex tool's output and whether it failed: the text itself, or the `output` of the
/// JSON it holds (`{"output": …, "metadata": {"exit_code": …}}` or `{"output": …, "exit_code": …}`),
/// also when it comes as a list of text parts, or `content` of an object.
fn codex_output(output: Option<&serde_json::Value>) -> (String, bool) {
    let exit_failed = |v: &serde_json::Value| {
        v.get("metadata")
            .and_then(|m| m.get("exit_code"))
            .or_else(|| v.get("exit_code"))
            .and_then(|c| c.as_i64())
            .is_some_and(|c| c != 0)
    };
    match output {
        // Parts of text: a part that is JSON with `output` is the command's own output (the parts
        // before it only say that the script ran); without one, the parts as they are.
        Some(serde_json::Value::Array(parts)) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect();
            let inner = texts.iter().find_map(|t| {
                let v = serde_json::from_str::<serde_json::Value>(t).ok()?;
                let out = v.get("output")?.as_str()?.to_string();
                Some((out, exit_failed(&v)))
            });
            inner.unwrap_or_else(|| (texts.join("\n"), false))
        }
        Some(serde_json::Value::String(text)) => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(v) if v.get("output").and_then(|o| o.as_str()).is_some() => (
                v.get("output")
                    .and_then(|o| o.as_str())
                    .unwrap_or_default()
                    .to_string(),
                exit_failed(&v),
            ),
            _ => (text.clone(), false),
        },
        Some(o @ serde_json::Value::Object(_)) => {
            let text = o
                .get("content")
                .or_else(|| o.get("output"))
                .and_then(|c| c.as_str())
                .unwrap_or_default()
                .to_string();
            let error = o.get("success").and_then(|x| x.as_bool()) == Some(false) || exit_failed(o);
            (text, error)
        }
        _ => (String::new(), false),
    }
}

/// The items of one line of Antigravity's `transcript.jsonl` (`{step_index, source, type, status,
/// created_at, content}`): a `USER_INPUT` the person typed (`source` `USER_EXPLICIT`, or none), a
/// `PLANNER_RESPONSE` (what it answered, and its tool calls in `tool_calls`: `name` and `args`), a
/// `GENERIC` step of the model (a tool's result: `content`, and `exit_code` for a command), and a
/// step of another type when it carries a tool call (`toolCall`/`tool_call`, or a list `toolCalls`)
/// or a tool's result (`output` or `result`). `USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC` and
/// `SYSTEM_MESSAGE` were seen (Antigravity CLI 1.5.30); the rest is read where it is recognisable and
/// every other line is left out. A step that is still running is left out. The `content` of a `USER_INPUT` wraps the prompt in more text: only a
/// marked `<USER_REQUEST>` part of it is shown, else all of it.
fn agy_items(line: &[u8]) -> Vec<TranscriptItem> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Vec::new();
    };
    if !v.is_object() {
        return Vec::new();
    }
    let s = |k: &str| v.get(k).and_then(|t| t.as_str());
    if matches!(
        s("status"),
        Some("RUNNING" | "PENDING" | "GENERATING" | "IN_PROGRESS")
    ) {
        return Vec::new();
    }
    let mut items = Items::new(s("created_at").map(str::to_string));
    let failed = matches!(s("status"), Some("ERROR" | "FAILED" | "CANCELED"));
    match s("type") {
        Some("USER_INPUT") => {
            if !matches!(s("source"), None | Some("USER_EXPLICIT")) {
                return Vec::new();
            }
            let content = s("content").unwrap_or_default();
            let text = between(content, "<USER_REQUEST>", "</USER_REQUEST>")
                .or_else(|| between(content, "<user_request>", "</user_request>"))
                .unwrap_or(content);
            items.said(TranscriptKind::User, text);
        }
        Some("PLANNER_RESPONSE") => {
            items.said(TranscriptKind::Assistant, s("content").unwrap_or_default());
            agy_tool_calls(&v, &mut items);
        }
        // What the system told the model (a `Stop` hook's note among them) is not shown.
        Some("SYSTEM_MESSAGE") => {}
        Some(_) => {
            agy_tool_calls(&v, &mut items);
            let exit_failed = v
                .get("exit_code")
                .and_then(|c| c.as_i64())
                .is_some_and(|c| c != 0);
            // A `GENERIC` step of the model is a tool's result: its `content` (the run's times, then
            // what the tool said).
            let result = ["output", "result"].iter().find_map(|k| s(k)).or_else(|| {
                s("content").filter(|_| s("type") == Some("GENERIC") && s("source") == Some("MODEL"))
            });
            if let Some(text) = result {
                items.tool_result(&agy_result(text), failed || exit_failed);
            }
        }
        None => {}
    }
    items.out
}

/// The text of an Antigravity tool result without the lines Antigravity puts before it (`Created At:
/// …`, `Completed At: …`) and, for a command, with what the command printed alone (`Command exited
/// with code N.` stays when it printed nothing). Its terminal's `\r` are taken out.
fn agy_result(text: &str) -> String {
    let text = text.replace('\r', "");
    let mut rest = text.as_str();
    for head in ["Created At:", "Completed At:"] {
        if let Some(after) = rest.strip_prefix(head) {
            rest = after.split_once('\n').map_or("", |(_, r)| r);
        }
    }
    match rest.split_once("Command output:\n") {
        Some((_, out)) if rest.starts_with("Command exited with code") && !out.trim().is_empty() => {
            out.to_string()
        }
        _ => rest.to_string(),
    }
}

/// The tool calls an Antigravity step carries, as tool items.
fn agy_tool_calls(v: &serde_json::Value, items: &mut Items) {
    let mut calls: Vec<&serde_json::Value> = Vec::new();
    for k in ["toolCall", "tool_call"] {
        if let Some(c) = v.get(k).filter(|c| c.is_object()) {
            calls.push(c);
        }
    }
    for k in ["toolCalls", "tool_calls"] {
        if let Some(list) = v.get(k).and_then(|l| l.as_array()) {
            calls.extend(list.iter().filter(|c| c.is_object()));
        }
    }
    for c in calls {
        let Some(name) = c.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        // `args` may be an object or JSON text.
        let args = match c.get("args").or_else(|| c.get("arguments")) {
            Some(serde_json::Value::String(t)) => {
                serde_json::from_str::<serde_json::Value>(t).unwrap_or(serde_json::Value::String(t.clone()))
            }
            Some(a) => a.clone(),
            None => serde_json::Value::Null,
        };
        // `transcript.jsonl` holds each value of `args` as JSON text (`"\"ls\""`); `transcript_full.jsonl`
        // holds the value itself.
        let args = match args {
            serde_json::Value::Object(o) => serde_json::Value::Object(
                o.into_iter()
                    .map(|(k, x)| {
                        let plain = x
                            .as_str()
                            .filter(|t| t.len() >= 2 && t.starts_with('"') && t.ends_with('"'))
                            .and_then(|t| serde_json::from_str::<String>(t).ok());
                        (k, plain.map_or(x, serde_json::Value::String))
                    })
                    .collect(),
            ),
            a => a,
        };
        let input = match &args {
            serde_json::Value::String(t) => t.clone(),
            serde_json::Value::Null => String::new(),
            a => tool_input(a),
        };
        items.tool_use(name, &input);
    }
}

/// The items of one line of Claude Code's conversation file.
fn claude_items(line: &[u8]) -> Vec<TranscriptItem> {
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
            // Antigravity's tools
            "CommandLine",
            "AbsolutePath",
            "TargetFile",
            "Path",
            "Url",
            "Query",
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
        let first = read(AgentKind::Claude, &p, None).unwrap();
        assert!(first.reset && !first.earlier && !first.more);
        assert_eq!(texts(&first), ["build it", "done"]);
        assert_eq!(first.items[0].kind, TranscriptKind::User);
        assert_eq!(first.items[1].kind, TranscriptKind::Assistant);
        assert_eq!(first.items[0].time.as_deref(), Some("2026-01-02T03:04:05.000Z"));
        let cursor = first.cursor.unwrap();
        assert_eq!(cursor.conversation, "0f0e0d0c-conversation");
        assert_eq!(cursor.offset, std::fs::metadata(&p).unwrap().len());

        let again = read(AgentKind::Claude, &p, Some(&cursor)).unwrap();
        assert!(again.items.is_empty() && !again.reset);
        assert_eq!(again.cursor.as_ref(), Some(&cursor));

        // A line Claude Code is still writing is left for the next read.
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "{}", says("one more")).unwrap();
        let half = says("half written");
        write!(f, "{}", &half[..half.len() / 2]).unwrap();
        let next = read(AgentKind::Claude, &p, Some(&cursor)).unwrap();
        assert_eq!(texts(&next), ["one more"]);
        let c2 = next.cursor.unwrap();
        writeln!(f, "{}", &half[half.len() / 2..]).unwrap();
        assert_eq!(
            texts(&read(AgentKind::Claude, &p, Some(&c2)).unwrap()),
            ["half written"]
        );
    }

    #[test]
    fn another_conversation_or_a_shorter_file_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = file(dir.path(), &[user("a"), says("b")]);
        let other = TranscriptCursor {
            conversation: "another".into(),
            offset: 3,
        };
        let r = read(AgentKind::Claude, &p, Some(&other)).unwrap();
        assert!(r.reset);
        assert_eq!(texts(&r), ["a", "b"]);
        let beyond = TranscriptCursor {
            conversation: "0f0e0d0c-conversation".into(),
            offset: 1 << 40,
        };
        assert!(read(AgentKind::Claude, &p, Some(&beyond)).unwrap().reset);
        // No file yet: nothing was said, and the first line is read from the start.
        let none = read(AgentKind::Claude, &dir.path().join("none.jsonl"), None).unwrap();
        assert!(none.reset && none.items.is_empty());
        assert_eq!(none.cursor.unwrap().offset, 0);
        assert!(read(AgentKind::Claude, dir.path(), None).is_err());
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
        let r = read(AgentKind::Claude, &p, None).unwrap();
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
        let a = read(AgentKind::Claude, &p, Some(&start)).unwrap();
        assert!(a.more && !a.reset);
        assert_eq!(a.items.len(), TRANSCRIPT_ITEMS_MAX);
        assert!(a.items[0].cut && a.items[0].text.len() <= TRANSCRIPT_TEXT_MAX);
        assert!(a.items[0].text.chars().all(|c| c == 'é'));
        let b = read(AgentKind::Claude, &p, a.cursor.as_ref()).unwrap();
        assert!(!b.more);
        assert_eq!(b.items.len(), 51);
        assert_eq!(
            b.items.last().unwrap().text,
            format!("line {}", TRANSCRIPT_ITEMS_MAX + 49)
        );
        // The end: the last items, and a word that earlier ones exist.
        let end = read(AgentKind::Claude, &p, None).unwrap();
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
        let r = read(AgentKind::Claude, &p, None).unwrap();
        // The first tail starts inside the long line: the second one reaches the start of the file.
        assert_eq!(texts(&r), ["before", "after"]);
        assert!(!r.earlier);
    }

    #[test]
    fn a_path_must_look_like_a_conversation_file() {
        // What is a full path differs: Windows wants a drive.
        let home = if cfg!(windows) {
            r"C:\Users\alex"
        } else {
            "/home/alex"
        };
        assert!(acceptable(&format!("{home}/.claude/projects/p/abc.jsonl")).is_some());
        assert!(acceptable("relative/abc.jsonl").is_none());
        assert!(acceptable(&format!("{home}/.ssh/id_ed25519")).is_none());
        assert!(acceptable(&format!("{home}/notes.json")).is_none());
        assert!(acceptable("").is_none());
        #[cfg(windows)]
        {
            assert!(acceptable(r"C:\Users\alex\.claude\projects\p\abc.jsonl").is_some());
            // No drive: the folder depends on where the daemon runs.
            assert!(acceptable("/home/alex/.claude/projects/p/abc.jsonl").is_none());
        }
    }

    #[test]
    fn a_codex_rollout_file() {
        let dir = tempfile::tempdir().unwrap();
        let t = "2026-12-13T05:00:00.000Z";
        let item = |payload: serde_json::Value| {
            serde_json::json!({"timestamp": t, "type": "response_item", "payload": payload}).to_string()
        };
        let lines = vec![
            serde_json::json!({"timestamp": t, "type": "session_meta", "payload": {"id": "x", "cwd": "/w"}})
                .to_string(),
            serde_json::json!({"timestamp": t, "type": "turn_context", "payload": {"cwd": "/w"}}).to_string(),
            item(serde_json::json!({"type": "message", "role": "developer",
                "content": [{"type": "input_text", "text": "<permissions instructions>…"}]})),
            item(serde_json::json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>/w</cwd>\n</environment_context>"}]})),
            item(serde_json::json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "list the files"}]})),
            serde_json::json!({"timestamp": t, "type": "event_msg",
                "payload": {"type": "user_message", "message": "list the files"}})
            .to_string(),
            item(
                serde_json::json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "hidden"}]}),
            ),
            item(
                serde_json::json!({"type": "function_call", "name": "shell", "call_id": "c1",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"ls -a\"],\"workdir\":\"/w\"}"}),
            ),
            item(
                serde_json::json!({"type": "function_call_output", "call_id": "c1",
                "output": "{\"output\":\"a\\nb\\n\",\"metadata\":{\"exit_code\":0}}"}),
            ),
            item(
                serde_json::json!({"type": "function_call", "name": "exec_command", "call_id": "c2",
                "arguments": "{\"cmd\":\"cat nope\"}"}),
            ),
            item(
                serde_json::json!({"type": "function_call_output", "call_id": "c2",
                "output": "{\"output\":\"no such file\",\"metadata\":{\"exit_code\":1}}"}),
            ),
            item(
                serde_json::json!({"type": "function_call", "name": "update_plan", "call_id": "c3",
                "arguments": "{\"plan\":[]}"}),
            ),
            item(
                serde_json::json!({"type": "function_call_output", "call_id": "c3", "output": "Plan updated"}),
            ),
            item(serde_json::json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Two files: a and b."}]})),
            "{\"type\": \"response_item\", \"payload\": 3}".to_string(),
        ];
        let p = dir.path().join("rollout-2026-12-13T05-00-00-019b2c3d-aaaa.jsonl");
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let r = read(AgentKind::Codex, &p, None).unwrap();
        let got: Vec<(TranscriptKind, &str, Option<&str>, bool)> = r
            .items
            .iter()
            .map(|i| (i.kind, i.text.as_str(), i.tool.as_deref(), i.error))
            .collect();
        assert_eq!(
            got,
            [
                (TranscriptKind::User, "list the files", None, false),
                (TranscriptKind::ToolUse, "ls -a", Some("shell"), false),
                (TranscriptKind::ToolResult, "a\nb", None, false),
                (TranscriptKind::ToolUse, "cat nope", Some("exec_command"), false),
                (TranscriptKind::ToolResult, "no such file", None, true),
                (
                    TranscriptKind::ToolUse,
                    "{\"plan\":[]}",
                    Some("update_plan"),
                    false
                ),
                (TranscriptKind::ToolResult, "Plan updated", None, false),
                (TranscriptKind::Assistant, "Two files: a and b.", None, false),
            ]
        );
        assert_eq!(r.items[0].time.as_deref(), Some(t));
        assert_eq!(
            r.cursor.unwrap().conversation,
            "rollout-2026-12-13T05-00-00-019b2c3d-aaaa"
        );
        // Claude Code's parser finds nothing in it, and Codex's nothing in Claude Code's file.
        assert!(read(AgentKind::Claude, &p, None).unwrap().items.is_empty());
        let c = file(dir.path(), &[user("hello"), says("hi")]);
        assert!(read(AgentKind::Codex, &c, None).unwrap().items.is_empty());
    }

    /// The shapes Codex CLI 0.174.0 wrote (2026-12-13): the `exec` tool with a script, outputs as
    /// lists of text parts, and the prompts smurg itself queued.
    #[test]
    fn a_codex_rollout_file_with_the_exec_tool_and_smurgs_own_notes() {
        let dir = tempfile::tempdir().unwrap();
        let item = |payload: serde_json::Value| {
            serde_json::json!({"timestamp": "2026-12-13T05:00:00.000Z", "type": "response_item", "payload": payload})
                .to_string()
        };
        let user = |text: &str| {
            item(serde_json::json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": text}]}))
        };
        let lines = [
            user("write the note"),
            user(&smurg_proto::local::prompt_note(
                &smurg_proto::local::owner_prompts(&["make a file".to_string()]),
                2,
            )),
            // A member's prompt, handed over by smurg 0.9.3.
            user(&smurg_proto::local::prompt_note(
                &[smurg_proto::local::NotePrompt {
                    from: Some("Bo"),
                    text: "and a test",
                }],
                0,
            )),
            user(&wake_note(3)),
            // What a `Stop` hook said to go on.
            user(&format!(
                "<hook_prompt hook_run_id=\"stop:15:/h/hooks.json\">{}</hook_prompt>",
                wake_note(1)
            )),
            item(
                serde_json::json!({"type": "custom_tool_call", "name": "exec", "call_id": "c1",
                "input": "text(await tools.exec_command({cmd:\"printf '%s\\\\n' 'hi' > note.txt\",\"workdir\":\"/w\"}))\n"}),
            ),
            item(
                serde_json::json!({"type": "custom_tool_call_output", "call_id": "c1", "output": [
                {"type": "input_text", "text": "Script completed\nWall time 0.1 seconds\nOutput:\n"},
                {"type": "input_text", "text": "{\"chunk_id\":\"f5\",\"exit_code\":1,\"output\":\"no such folder\\n\"}"}]}),
            ),
            item(
                serde_json::json!({"type": "custom_tool_call", "name": "exec", "call_id": "c2",
                "input": "const a = 1; text(String(a))"}),
            ),
            item(
                serde_json::json!({"type": "custom_tool_call_output", "call_id": "c2",
                "output": "Script running with cell ID 2\nOutput:\n"}),
            ),
            item(
                serde_json::json!({"type": "function_call_output", "call_id": "c3", "output": [
                {"type": "input_text", "text": "Script completed\n"},
                {"type": "input_text", "text": "plain words"}]}),
            ),
        ];
        let p = dir.path().join("rollout-2026-12-13T05-00-00-019b2c3d-bbbb.jsonl");
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let r = read(AgentKind::Codex, &p, None).unwrap();
        let got: Vec<(TranscriptKind, &str, bool)> = r
            .items
            .iter()
            .map(|i| (i.kind, i.text.as_str(), i.error))
            .collect();
        assert_eq!(
            got,
            vec![
                (TranscriptKind::User, "write the note", false),
                (TranscriptKind::ToolUse, "printf '%s\\n' 'hi' > note.txt", false),
                (TranscriptKind::ToolResult, "no such folder", true),
                (TranscriptKind::ToolUse, "const a = 1; text(String(a))", false),
                (
                    TranscriptKind::ToolResult,
                    "Script running with cell ID 2\nOutput:",
                    false
                ),
                (
                    TranscriptKind::ToolResult,
                    "Script completed\n\nplain words",
                    false
                ),
            ]
        );
    }

    #[test]
    fn an_antigravity_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("brain/5f4e3d2c-1111/.system_generated/logs");
        std::fs::create_dir_all(&logs).unwrap();
        let step = |i: u32, ty: &str, extra: serde_json::Value| {
            let mut v = serde_json::json!({"step_index": i, "source": "MODEL", "type": ty,
                "status": "DONE", "created_at": "2026-12-13T05:00:00Z"});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v.to_string()
        };
        let wrapped =
            "Some text Antigravity puts first.\n<USER_REQUEST>\nfix the build\n</USER_REQUEST>\nMore of it.";
        let lines = vec![
            step(
                0,
                "USER_INPUT",
                serde_json::json!({"source": "USER_EXPLICIT", "content": wrapped}),
            ),
            step(
                1,
                "USER_INPUT",
                serde_json::json!({"source": "USER_EXPLICIT",
                "content": "plain words with no marked part"}),
            ),
            step(
                2,
                "USER_INPUT",
                serde_json::json!({"source": "SYSTEM", "content": "not typed"}),
            ),
            step(
                3,
                "PLANNER_RESPONSE",
                serde_json::json!({"content": "I run the build."}),
            ),
            step(
                4,
                "RUN_COMMAND",
                serde_json::json!({"toolCall": {"name": "run_command",
                "args": {"CommandLine": "cargo build", "Cwd": "/w"}}}),
            ),
            step(
                5,
                "RUN_COMMAND",
                serde_json::json!({"status": "ERROR", "output": "error[E0425]"}),
            ),
            step(
                6,
                "PLANNER_RESPONSE",
                serde_json::json!({"status": "RUNNING", "content": "half"}),
            ),
            step(7, "CHECKPOINT", serde_json::json!({"content": "not shown"})),
            step(
                8,
                "VIEW_FILE",
                serde_json::json!({"tool_calls": [{"name": "view_file",
                "arguments": "{\"AbsolutePath\":\"/w/src/main.rs\"}"}, {"no": "name"}]}),
            ),
            // As Antigravity CLI 1.5.30 writes a command: the call in the answer, its result a step.
            step(
                9,
                "PLANNER_RESPONSE",
                serde_json::json!({"thinking": "not shown", "tool_calls": [{"name": "run_command",
                "args": {"CommandLine": "\"smurg agents\"", "WaitMsBeforeAsync": "5000"}}]}),
            ),
            step(
                9,
                "PLANNER_RESPONSE",
                serde_json::json!({"tool_calls": [{"name": "read_file",
                "args": {"Path": "/w/notes.md", "StartLine": 90}}]}),
            ),
            step(
                10,
                "GENERIC",
                serde_json::json!({"exit_code": 0, "content": "Created At: 2026-12-13T14:12:30+08:00\n\
                Completed At: 2026-12-13T14:12:30+08:00\nCommand exited with code 0.\n\nCommand output:\n\
                ADDRESS  STATUS\r\nhost-a/agy-1  idle\r\n"}),
            ),
            step(
                11,
                "GENERIC",
                serde_json::json!({"exit_code": 1, "content": "Created At: x\nCompleted At: y\n\
                Command exited with code 1.\n\nCommand output:\n"}),
            ),
            step(
                12,
                "GENERIC",
                serde_json::json!({"content": "Created At: x\nCompleted At: y\nShowing lines 1-1 of 1\n1: text"}),
            ),
            step(
                13,
                "SYSTEM_MESSAGE",
                serde_json::json!({"source": "SYSTEM", "content": "Stop hook blocked termination: a note"}),
            ),
            "[1, 2]".to_string(),
            "{\"type\": 5}".to_string(),
        ];
        let p = logs.join("transcript.jsonl");
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let r = read(AgentKind::Antigravity, &p, None).unwrap();
        let got: Vec<(TranscriptKind, &str, Option<&str>, bool)> = r
            .items
            .iter()
            .map(|i| (i.kind, i.text.as_str(), i.tool.as_deref(), i.error))
            .collect();
        assert_eq!(
            got,
            [
                (TranscriptKind::User, "fix the build", None, false),
                (
                    TranscriptKind::User,
                    "plain words with no marked part",
                    None,
                    false
                ),
                (TranscriptKind::Assistant, "I run the build.", None, false),
                (TranscriptKind::ToolUse, "cargo build", Some("run_command"), false),
                (TranscriptKind::ToolResult, "error[E0425]", None, true),
                (
                    TranscriptKind::ToolUse,
                    "/w/src/main.rs",
                    Some("view_file"),
                    false
                ),
                (
                    TranscriptKind::ToolUse,
                    "smurg agents",
                    Some("run_command"),
                    false
                ),
                (TranscriptKind::ToolUse, "/w/notes.md", Some("read_file"), false),
                (
                    TranscriptKind::ToolResult,
                    "ADDRESS  STATUS\nhost-a/agy-1  idle",
                    None,
                    false
                ),
                (
                    TranscriptKind::ToolResult,
                    "Command exited with code 1.\n\nCommand output:",
                    None,
                    true
                ),
                (
                    TranscriptKind::ToolResult,
                    "Showing lines 1-1 of 1\n1: text",
                    None,
                    false
                ),
            ]
        );
        assert_eq!(r.items[0].time.as_deref(), Some("2026-12-13T05:00:00Z"));
        // Every conversation's file has the same name: the conversation is its folder.
        assert_eq!(r.cursor.unwrap().conversation, "5f4e3d2c-1111");
    }
}
