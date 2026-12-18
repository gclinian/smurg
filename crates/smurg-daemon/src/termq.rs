//! Terminal queries and typed drafts (section 7).
//!
//! - [`Scanner`]: finds the queries a program writes that a terminal must answer: Primary Device
//!   Attributes (`ESC [ c`, `ESC [ 0 c`), Device Status Report (`ESC [ 5 n`) and Cursor Position
//!   Report (`ESC [ 6 n`), also when a sequence is split over two reads. The daemon always answers
//!   them itself from the screen model: a program nobody watches does not hang, and the interface's terminal
//!   swallows these queries on purpose (so there is exactly one answer).
//! - [`draft_change`]: whether a person's input leaves text in the prompt (a draft): then the idle wake
//!   note is not pasted, so it never lands in the middle of what someone is typing.
//! - [`ends_with_enter`]: whether the last key of a person's input was Enter (a dialog was answered).
//! - [`prompt_is_empty`]: whether a screen shows the agent's input box with nothing in it: the proof
//!   that ends a draft nothing else ended (a menu was used and closed, a dialog was answered by a key).

use smurg_proto::types::AgentKind;

/// A query the daemon may answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    /// `ESC [ c` / `ESC [ 0 c`.
    DeviceAttributes,
    /// `ESC [ 5 n`.
    Status,
    /// `ESC [ 6 n`.
    CursorPosition,
}

/// The longest control sequence the scanner follows; longer ones are not queries.
const MAX_SEQ: usize = 32;

/// Finds queries in a byte stream, across reads.
#[derive(Debug, Default)]
pub struct Scanner {
    /// Bytes of an unfinished sequence: `ESC`, then `[`, then parameters and intermediates.
    seq: Vec<u8>,
}

impl Scanner {
    /// Feeds bytes; returns each query with the index just past its last byte in `data`.
    pub fn feed(&mut self, data: &[u8]) -> Vec<(usize, Query)> {
        let mut found = Vec::new();
        for (i, &b) in data.iter().enumerate() {
            if b == 0x1b {
                self.seq.clear();
                self.seq.push(b);
                continue;
            }
            if self.seq.is_empty() {
                continue;
            }
            if self.seq.len() == 1 {
                if b == b'[' {
                    self.seq.push(b);
                } else {
                    self.seq.clear();
                }
                continue;
            }
            match b {
                0x20..=0x3f => {
                    self.seq.push(b);
                    if self.seq.len() > MAX_SEQ {
                        self.seq.clear();
                    }
                }
                0x40..=0x7e => {
                    let params = &self.seq[2..];
                    let q = match (b, params) {
                        (b'c', b"" | b"0") => Some(Query::DeviceAttributes),
                        (b'n', b"5") => Some(Query::Status),
                        (b'n', b"6") => Some(Query::CursorPosition),
                        _ => None,
                    };
                    if let Some(q) = q {
                        found.push((i + 1, q));
                    }
                    self.seq.clear();
                }
                _ => self.seq.clear(),
            }
        }
        found
    }
}

/// The answer to a query. `cursor` is the cursor's (row, column), 0-based.
pub fn answer(q: Query, cursor: (u16, u16)) -> Vec<u8> {
    match q {
        // A VT100 with advanced video, what xterm-compatible terminals commonly answer.
        Query::DeviceAttributes => b"\x1b[?1;2c".to_vec(),
        Query::Status => b"\x1b[0n".to_vec(),
        Query::CursorPosition => {
            format!("\x1b[{};{}R", cursor.0 as u32 + 1, cursor.1 as u32 + 1).into_bytes()
        }
    }
}

/// What a person's input does to the draft flag: `Some(true)` when it leaves text in the prompt,
/// `Some(false)` when it clears it (Ctrl-C or Ctrl-U, with nothing typed after), `None` when it does
/// not change it (a bare Enter, or only the answers a terminal sends by itself: focus reports, cursor
/// and device reports, OSC and DCS replies).
pub fn draft_change(input: &[u8]) -> Option<bool> {
    let mut result = None;
    let mut content = false;
    let mut i = 0;
    while i < input.len() {
        let b = input[i];
        match b {
            0x03 | 0x15 => {
                content = false;
                result = Some(false);
                i += 1;
            }
            b'\r' | b'\n' => i += 1,
            // Escape alone (the last byte) closes a menu or does nothing: it never leaves text.
            0x1b if i + 1 == input.len() => i += 1,
            0x1b => {
                let (len, report) = escape(&input[i..]);
                if !report {
                    content = true;
                }
                i += len.max(1);
            }
            _ => {
                content = true;
                i += 1;
            }
        }
    }
    if content { Some(true) } else { result }
}

/// Whether the last key of a person's input was Enter: `Some(true)` when it was, `Some(false)` when
/// another key came after the last Enter (or there was no Enter), `None` when the input holds no key
/// at all (only what a terminal sends by itself) or only an Escape.
pub fn ends_with_enter(input: &[u8]) -> Option<bool> {
    let mut result = None;
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'\r' | b'\n' => {
                result = Some(true);
                i += 1;
            }
            0x1b if i + 1 == input.len() => i += 1,
            0x1b => {
                let (len, report) = escape(&input[i..]);
                if !report {
                    result = Some(false);
                }
                i += len.max(1);
            }
            _ => {
                result = Some(false);
                i += 1;
            }
        }
    }
    result
}

/// The mark Claude Code draws at the start of its input box (and before the chosen line of a menu).
const PROMPT_MARK: char = '\u{276f}';
/// The mark Antigravity's CLI draws at the start of its input box.
const AGY_MARK: char = '>';
/// The mark Codex draws at the start of its input box.
const CODEX_MARK: char = '\u{203a}';
/// The line Claude Code draws above and below its input box.
const RULE: char = '\u{2500}';
/// A rule is at least this many [`RULE`] characters.
const RULE_MIN: usize = 8;

/// True when the screen (its rows from the top) shows the agent's input box with nothing in it. A menu
/// or a dialog (they replace the box, or put text after the mark), typed text, a second line of a
/// draft, a suggestion shown in the box, or a look this function does not know all give `false`: it
/// only ever proves that the box is empty.
///
/// - Claude Code: the last row that starts with `❯` holds nothing else, at the left edge, and the rows
///   right above and below it are rules of `─`.
/// - Antigravity: the same with `>`.
/// - Codex: the last row that starts with `›` holds nothing else, at the left edge or after one blank
///   (used only when `codex queue` failed and the note is typed).
pub fn prompt_is_empty<S: AsRef<str>>(agent: AgentKind, rows: &[S]) -> bool {
    match agent {
        AgentKind::Claude => boxed_prompt_is_empty(PROMPT_MARK, rows),
        AgentKind::Antigravity => boxed_prompt_is_empty(AGY_MARK, rows),
        AgentKind::Codex => {
            let Some(row) = rows
                .iter()
                .map(AsRef::as_ref)
                .rfind(|row| row.trim_start_matches(blank).starts_with(CODEX_MARK))
            else {
                return false;
            };
            let lead = row.chars().take_while(|c| blank(*c)).count();
            lead <= 1 && row.chars().skip(lead + 1).all(blank)
        }
    }
}

fn blank(c: char) -> bool {
    c.is_whitespace() || c == '\u{a0}'
}

/// Claude Code's and Antigravity's look: the mark alone at the left edge, between two rules.
fn boxed_prompt_is_empty<S: AsRef<str>>(mark: char, rows: &[S]) -> bool {
    let is_rule = |row: &str| {
        let row = row.trim_matches(blank);
        row.chars().count() >= RULE_MIN && row.chars().all(|c| c == RULE)
    };
    let Some(at) = rows
        .iter()
        .rposition(|row| row.as_ref().trim_start_matches(blank).starts_with(mark))
    else {
        return false;
    };
    let row = rows[at].as_ref();
    // The box starts at the left edge; a menu's mark is indented.
    row.starts_with(mark)
        && row.chars().skip(1).all(blank)
        && at > 0
        && is_rule(rows[at - 1].as_ref())
        && rows.get(at + 1).is_some_and(|below| is_rule(below.as_ref()))
}

/// The length of the escape sequence at the start of `s` and whether it is one a terminal sends by
/// itself (a report), not a key.
fn escape(s: &[u8]) -> (usize, bool) {
    match s.get(1) {
        Some(b'[') => {
            let mut j = 2;
            while j < s.len() && (0x20..=0x3f).contains(&s[j]) {
                j += 1;
            }
            match s.get(j) {
                // focus in/out, cursor position report, device attributes, status, window reports,
                // mode reports (`$y`)
                Some(b'I' | b'O' | b'R' | b'c' | b'n' | b't' | b'y') => (j + 1, true),
                Some(_) => (j + 1, false),
                None => (s.len(), false),
            }
        }
        Some(b']') | Some(b'P') => {
            // OSC / DCS: up to BEL or ESC \
            let mut j = 2;
            while j < s.len() {
                if s[j] == 0x07 {
                    return (j + 1, true);
                }
                if s[j] == 0x1b && s.get(j + 1) == Some(&b'\\') {
                    return (j + 2, true);
                }
                j += 1;
            }
            (s.len(), true)
        }
        Some(_) => (2, false),
        None => (1, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_queries_also_split() {
        let mut s = Scanner::default();
        assert_eq!(s.feed(b"hi\x1b[c"), vec![(5, Query::DeviceAttributes)]);
        assert_eq!(
            s.feed(b"\x1b[0c\x1b[5n"),
            vec![(4, Query::DeviceAttributes), (8, Query::Status)]
        );
        assert_eq!(s.feed(b"x\x1b["), vec![]);
        assert_eq!(s.feed(b"6"), vec![]);
        assert_eq!(s.feed(b"nrest"), vec![(1, Query::CursorPosition)]);
        // not queries
        assert_eq!(s.feed(b"\x1b[?6n\x1b[1c\x1b[2J\x1b[31m\x1b]0;t\x07\x1bc"), vec![]);
        // an escape inside a sequence starts over
        assert_eq!(s.feed(b"\x1b[1\x1b[6n"), vec![(7, Query::CursorPosition)]);
        assert_eq!(answer(Query::CursorPosition, (0, 4)), b"\x1b[1;5R".to_vec());
        assert_eq!(answer(Query::Status, (0, 0)), b"\x1b[0n".to_vec());
    }

    #[test]
    fn drafts() {
        assert_eq!(draft_change(b"abc"), Some(true));
        assert_eq!(draft_change(b"\r"), None);
        assert_eq!(draft_change(b"abc\r"), Some(true));
        assert_eq!(draft_change(b"\x03"), Some(false));
        assert_eq!(draft_change(b"abc\x15"), Some(false));
        assert_eq!(draft_change(b"\x15x"), Some(true));
        // what a terminal sends by itself is not typing
        assert_eq!(draft_change(b"\x1b[I"), None);
        assert_eq!(draft_change(b"\x1b[O\x1b[12;4R\x1b[?1;2c"), None);
        assert_eq!(draft_change(b"\x1b]11;rgb:0000/0000/0000\x1b\\"), None);
        // keys are
        assert_eq!(draft_change(b"\x1b[A"), Some(true));
        // Escape alone leaves no text; Alt with a key (Escape first) may
        assert_eq!(draft_change(b"\x1b"), None);
        assert_eq!(draft_change(b"\x1b\r"), Some(true));
        assert_eq!(draft_change(b"\x1bb"), Some(true));
        assert_eq!(draft_change(b"\x1b[200~pasted\x1b[201~"), Some(true));
    }

    #[test]
    fn the_last_key() {
        assert_eq!(ends_with_enter(b"\r"), Some(true));
        assert_eq!(
            ends_with_enter(b"\x1b[B\r"),
            Some(true),
            "Down then Enter: a menu answered"
        );
        assert_eq!(ends_with_enter(b"\x1b[B"), Some(false));
        assert_eq!(ends_with_enter(b"\rfix th"), Some(false), "typed after the Enter");
        assert_eq!(ends_with_enter(b"abc"), Some(false));
        // nothing a person pressed, or only Escape: no change
        assert_eq!(ends_with_enter(b"\x1b[I\x1b[3;4R"), None);
        assert_eq!(ends_with_enter(b"\x1b"), None);
        assert_eq!(ends_with_enter(b""), None);
    }

    #[test]
    fn an_empty_input_box_is_recognised_and_nothing_else() {
        let rule = "\u{2500}".repeat(40);
        let status = "  \u{23f5}\u{23f5} auto mode on (shift+tab to cycle)";
        let screen = |box_rows: &[&str]| -> Vec<String> {
            let mut rows = vec!["\u{23fa} done".to_string(), String::new(), rule.clone()];
            rows.extend(box_rows.iter().map(|r| r.to_string()));
            rows.extend([rule.clone(), status.to_string(), String::new()]);
            rows
        };
        // as Claude Code draws it: the mark and a no-break space
        assert!(prompt_is_empty(AgentKind::Claude, &screen(&["\u{276f}\u{a0}"])));
        assert!(prompt_is_empty(AgentKind::Claude, &screen(&["\u{276f}"])));
        assert!(prompt_is_empty(AgentKind::Claude, &screen(&["\u{276f}   "])));
        // typed text, a suggestion, a second line
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &screen(&["\u{276f}\u{a0}fix the bug"])
        ));
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &screen(&["\u{276f}\u{a0}Try \"refactor <filepath>\""])
        ));
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &screen(&["\u{276f}\u{a0}", "  second line"])
        ));
        // a menu: its mark is indented and has text; no box at all
        let trust = vec![
            rule.clone(),
            " Accessing workspace:".to_string(),
            " \u{276f} No, exit".to_string(),
            "   Yes, I trust this folder".to_string(),
            " Enter to confirm".to_string(),
        ];
        assert!(!prompt_is_empty(AgentKind::Claude, &trust));
        let status_menu = vec![
            rule.clone(),
            "  Model: opus".to_string(),
            "  Esc to close".to_string(),
        ];
        assert!(!prompt_is_empty(AgentKind::Claude, &status_menu));
        // an old empty box above a menu that is open now
        let mut stale = screen(&["\u{276f}\u{a0}"]);
        stale.extend([" \u{276f} 1. Yes".to_string(), "   2. No".to_string()]);
        assert!(!prompt_is_empty(AgentKind::Claude, &stale));
        // an indented mark alone is not the box; a box without its rules is not known
        assert!(!prompt_is_empty(AgentKind::Claude, &screen(&[" \u{276f}"])));
        assert!(!prompt_is_empty(AgentKind::Claude, &["\u{276f}".to_string()]));
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &["text".to_string(), "\u{276f}".to_string(), rule.clone()]
        ));
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &[rule.clone(), "\u{276f}".to_string()]
        ));
        assert!(!prompt_is_empty(
            AgentKind::Claude,
            &[rule, "\u{276f}".to_string(), "\u{2500}\u{2500}".to_string()]
        ));
        assert!(!prompt_is_empty::<String>(AgentKind::Claude, &[]));
    }

    #[test]
    fn the_empty_input_box_of_each_agent() {
        let rule = "\u{2500}".repeat(40);
        let boxed = |line: &str| vec!["done".to_string(), rule.clone(), line.to_string(), rule.clone()];
        // Antigravity: `>` between two rules, like Claude Code's box.
        assert!(prompt_is_empty(AgentKind::Antigravity, &boxed(">")));
        assert!(prompt_is_empty(AgentKind::Antigravity, &boxed(">  ")));
        assert!(!prompt_is_empty(AgentKind::Antigravity, &boxed("> fix it")));
        assert!(!prompt_is_empty(AgentKind::Antigravity, &boxed(" > 1. Yes")));
        assert!(!prompt_is_empty(AgentKind::Antigravity, &[">".to_string()]));
        // each agent knows only its own mark
        assert!(!prompt_is_empty(AgentKind::Claude, &boxed(">")));
        assert!(!prompt_is_empty(AgentKind::Antigravity, &boxed("\u{276f}")));
        // Codex: `›` alone
        let codex = |line: &str| {
            vec![
                "• Ran cargo test".to_string(),
                String::new(),
                line.to_string(),
                String::new(),
            ]
        };
        assert!(prompt_is_empty(AgentKind::Codex, &codex("\u{203a}")));
        assert!(prompt_is_empty(AgentKind::Codex, &codex(" \u{203a} ")));
        assert!(!prompt_is_empty(
            AgentKind::Codex,
            &codex("\u{203a} Ask Codex to do anything")
        ));
        assert!(!prompt_is_empty(
            AgentKind::Codex,
            &codex("    \u{203a} 1. Yes, proceed")
        ));
        assert!(!prompt_is_empty(AgentKind::Codex, &codex("\u{276f}")));
        assert!(!prompt_is_empty::<String>(AgentKind::Codex, &[]));
    }
}
