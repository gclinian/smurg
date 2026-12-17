//! The checks of what another machine sent, shared by the daemon and the web app: text a person sees is
//! clean, lists are bounded, and a line of another computer's local API says which computer it is from.

use crate::ids::MachineId;
use crate::local::{
    PROMPT_KEEP, PROMPT_MAX_BYTES, PROMPT_QUEUE_MAX, RequestId, SessionPromptResult, SessionTranscriptResult,
    TRANSCRIPT_ITEMS_MAX, TRANSCRIPT_TEXT_MAX,
};
use crate::types::{FileEntry, MAX_LINE_CHARS, SessionInfo, is_clean_line, is_clean_text, validate_rel_path};
use serde::Deserialize;

/// A peer's text in an error, cut to a sane length.
pub fn clip(s: &str) -> String {
    let mut s: String = s.chars().filter(|c| !c.is_control()).take(300).collect();
    if s.is_empty() {
        s.push_str("(no message)");
    }
    s
}

/// True for a session entry `peer` may send: its own session, with text that passes
/// [`SessionInfo::check`].
pub fn session_ok(peer: &MachineId, s: &SessionInfo) -> bool {
    &s.machine == peer && s.check().is_ok()
}

/// True for a file entry whose path is a clean relative path (no control or bidirectional characters,
/// no `..`).
pub fn entry_ok(e: &FileEntry) -> bool {
    e.path.len() <= 4096 && is_clean_line(&e.path, 4096) && validate_rel_path(&e.path).is_ok()
}

/// A line from another computer's local API, marked with that computer: `{"via":"<machine id>",…`.
pub fn tag_line(line: &str, machine: &MachineId) -> String {
    let body = line.trim_end_matches(['\n', '\r']);
    match body.strip_prefix('{') {
        Some(rest) if rest.trim_start() != "}" => format!("{{\"via\":\"{machine}\",{rest}\n"),
        _ => format!("{{\"via\":\"{machine}\"}}\n"),
    }
}

/// A line that another computer's local API sent, made fit for a client of this daemon: `None`
/// unless it is one JSON object that is an event (it has `event`) or a response (it has an `id`).
/// The line is written anew from what was parsed, so it is one line whatever bytes came (a line
/// break inside it would otherwise reach the client as a second line, one that does not say where
/// it is from), and `via` is that computer whatever the line said. With it: the id of a response
/// line (none for an event line), which the caller holds against the requests it sent there.
pub fn remote_line(line: &str, machine: &MachineId) -> Option<(String, Option<RequestId>)> {
    let mut obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(line).ok()?;
    obj.insert("via".to_string(), serde_json::Value::String(machine.to_string()));
    let id = match obj.contains_key("event") {
        true => None,
        false => Some(RequestId::deserialize(obj.get("id")?).ok()?),
    };
    let mut out = serde_json::to_string(&obj).ok()?;
    out.push('\n');
    Some((out, id))
}

/// The fingerprint of a computer's key, as the people compare it: the hex of the first 8 bytes of
/// the machine id, in groups of four.
pub fn fingerprint(machine: &MachineId) -> String {
    let hex = machine.to_string();
    let head: Vec<&str> = (0..4).filter_map(|i| hex.get(i * 4..i * 4 + 4)).collect();
    head.join("-")
}

/// A conversation another machine sent ([`crate::peer::PeerRes::Transcript`], section 7a), made safe to pass to the
/// app: at most [`TRANSCRIPT_ITEMS_MAX`] items (the last), and an item, a prompt or a writer's name
/// that is too long or holds control characters other than newline and tab is left out (text another
/// member's machine sends is checked where it enters, section 3).
pub fn checked_remote(mut r: SessionTranscriptResult) -> SessionTranscriptResult {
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
pub fn checked_prompts(mut r: SessionPromptResult) -> SessionPromptResult {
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
