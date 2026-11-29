//! Terminal queries and typed drafts (section 7).
//!
//! - [`Scanner`]: finds the queries a program writes that a terminal must answer: Primary Device
//!   Attributes (`ESC [ c`, `ESC [ 0 c`), Device Status Report (`ESC [ 5 n`) and Cursor Position
//!   Report (`ESC [ 6 n`), also when a sequence is split over two reads. When no viewer of the
//!   machine's own app is attached, the daemon answers them itself from the screen model, so a program
//!   nobody watches does not hang waiting for an answer; with an owner viewer attached, that viewer's
//!   terminal answers and the daemon stays silent.
//! - [`draft_change`]: whether a person's input leaves text in the prompt (a draft): then the idle wake
//!   note is not pasted, so it never lands in the middle of what someone is typing.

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
        assert_eq!(draft_change(b"\x1b[200~pasted\x1b[201~"), Some(true));
    }
}
