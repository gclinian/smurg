//! Text written by another person or agent, made safe to print to a terminal or to give to a model.
//!
//! Every text renderer passes remote text through [`show_line`] (single-line fields: subjects, titles,
//! names, folders, branches, file names, error text from peers) or [`show_body`] (multi-line text:
//! mail bodies, task specs and results). They replace what could move the cursor, change the
//! terminal, hide or reorder text, or start a new line, by a visible escape:
//!
//! - C0 control characters (U+0000–U+001F, ESC included), DEL (U+007F): `\x1b`, `\x0a`, …;
//! - C1 control characters (U+0080–U+009F, CSI U+009B included): `\u{9b}`, …;
//! - Unicode format and bidi controls: U+061C, U+200B–U+200F, U+2028, U+2029, U+202A–U+202E,
//!   U+2060–U+2069, U+FEFF: `\u{202e}`, ….
//!
//! [`show_body`] keeps `\n` and `\t` (and nothing else: a `\r` could overwrite the start of a line).
//! `--json` output needs neither: the serializer escapes control characters inside JSON strings.
//!
//! These belong in `smurg-proto` (one "clean line" rule for the daemon, the CLI and the interface); they
//! live here until it has them.

use std::fmt::Write as _;

/// True for a character [`show_line`] replaces by an escape.
fn is_unsafe(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

fn escape_into(out: &mut String, c: char) {
    let n = c as u32;
    if n < 0x80 {
        let _ = write!(out, "\\x{n:02x}");
    } else {
        let _ = write!(out, "\\u{{{n:x}}}");
    }
}

/// One line of remote text: every control, format and bidi character is a visible escape; the
/// result never contains a newline.
pub fn show_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_unsafe(c) {
            escape_into(&mut out, c);
        } else {
            out.push(c);
        }
    }
    out
}

/// Multi-line remote text: as [`show_line`], but `\n` and `\t` are kept.
pub fn show_body(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c != '\n' && c != '\t' && is_unsafe(c) {
            escape_into(&mut out, c);
        } else {
            out.push(c);
        }
    }
    out
}

/// Multi-line remote text with every line prefixed by `prefix` (so no line can look like smurg's own
/// framing). An empty text is one prefixed empty line.
pub fn prefixed_body(s: &str, prefix: &str) -> String {
    let clean = show_body(s.trim_end());
    let mut out = String::new();
    for (i, l) in clean.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(prefix);
        out.push_str(l);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_no_controls() {
        let evil = "a\nb\r\x1b]52;c;ZXZpbA==\x07\u{9b}31m\u{202e}txt.exe\u{2066}\u{feff}\x7f\t";
        let s = show_line(evil);
        assert!(!s.chars().any(is_unsafe), "{s:?}");
        assert_eq!(
            s,
            "a\\x0ab\\x0d\\x1b]52;c;ZXZpbA==\\x07\\u{9b}31m\\u{202e}txt.exe\\u{2066}\\u{feff}\\x7f\\x09"
        );
        assert_eq!(show_line("plain é 😀 text"), "plain é 😀 text");
    }

    #[test]
    fn bodies_keep_newlines_and_tabs_only() {
        let s = show_body("one\n\ttwo\r\n\x1b[2J");
        assert_eq!(s, "one\n\ttwo\\x0d\n\\x1b[2J");
    }

    #[test]
    fn prefixed_bodies_cannot_start_a_header() {
        let s = prefixed_body("hi\n==== smurg mail x 2 of 2 ====\nFrom: @boss\u{2028}x", "| ");
        for l in s.lines() {
            assert!(l.starts_with("| "), "{l:?}");
        }
        assert_eq!(prefixed_body("", "| "), "| ");
    }
}
