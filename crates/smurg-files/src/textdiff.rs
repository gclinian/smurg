//! A small text diff for merging a file changed on disk into its document: the edits are as small as
//! a bounded diff finds, so the positions of other people's cursors (Yjs relative positions) survive.

use similar::{Algorithm, DiffOp, TextDiff};
use std::time::Duration;

/// Above this many bytes in the changed middle, diff by lines instead of characters.
const CHAR_DIFF_LIMIT: usize = 64 * 1024;
/// The longest a diff may take; past it `similar` returns a coarser (still correct) result.
const DIFF_TIMEOUT: Duration = Duration::from_millis(200);

/// One edit: at byte `at` of the old text, delete `delete` bytes and insert `insert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edit {
    pub at: usize,
    pub delete: usize,
    pub insert: String,
}

fn common_prefix(a: &str, b: &str) -> usize {
    let mut n = 0;
    for ((i, ca), cb) in a.char_indices().zip(b.chars()) {
        if ca != cb {
            return i;
        }
        n = i + ca.len_utf8();
    }
    n
}

fn common_suffix(a: &str, b: &str) -> usize {
    let mut n = 0;
    for (ca, cb) in a.chars().rev().zip(b.chars().rev()) {
        if ca != cb {
            break;
        }
        n += ca.len_utf8();
    }
    n
}

/// The edits that turn `old` into `new`, in ascending order of `at` (positions in `old`); apply them
/// from the last to the first.
pub(crate) fn edits(old: &str, new: &str) -> Vec<Edit> {
    if old == new {
        return Vec::new();
    }
    let pre = common_prefix(old, new);
    let suf = common_suffix(&old[pre..], &new[pre..]);
    let om = &old[pre..old.len() - suf];
    let nm = &new[pre..new.len() - suf];
    if om.is_empty() || nm.is_empty() {
        return vec![Edit {
            at: pre,
            delete: om.len(),
            insert: nm.to_string(),
        }];
    }
    let mut cfg = TextDiff::configure();
    cfg.algorithm(Algorithm::Myers).timeout(DIFF_TIMEOUT);
    let diff = if om.len() + nm.len() <= CHAR_DIFF_LIMIT {
        cfg.diff_chars(om, nm)
    } else {
        cfg.diff_lines(om, nm)
    };
    // Slices are chars or lines; turn slice ranges into byte ranges.
    let old_off = offsets(diff.iter_old_slices());
    let new_off = offsets(diff.iter_new_slices());
    let mut out: Vec<Edit> = Vec::new();
    for op in diff.ops() {
        let (tag, or, nr) = op.as_tag_tuple();
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let _ = tag;
        let ob = old_off[or.start]..old_off[or.end];
        let nb = new_off[nr.start]..new_off[nr.end];
        let e = Edit {
            at: pre + ob.start,
            delete: ob.len(),
            insert: nm[nb].to_string(),
        };
        // Merge with the previous edit when they touch.
        if let Some(last) = out.last_mut()
            && last.at + last.delete == e.at
        {
            last.delete += e.delete;
            last.insert.push_str(&e.insert);
            continue;
        }
        out.push(e);
    }
    out
}

fn offsets<'a>(slices: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut v = vec![0];
    let mut n = 0;
    for s in slices {
        n += s.len();
        v.push(n);
    }
    v
}

/// Applies edits to a string (for tests and checks).
#[cfg(test)]
pub(crate) fn apply(old: &str, edits: &[Edit]) -> String {
    let mut s = old.to_string();
    for e in edits.iter().rev() {
        s.replace_range(e.at..e.at + e.delete, &e.insert);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs_apply() {
        let cases = [
            ("", "abc"),
            ("abc", ""),
            ("hello world", "hello brave world"),
            ("a\nb\nc\n", "a\nB\nc\nd\n"),
            ("üñï 😀 x", "üñ 😀😀 xy"),
            ("one two three four", "zero two tree four five"),
            ("same", "same"),
        ];
        for (a, b) in cases {
            let e = edits(a, b);
            assert_eq!(apply(a, &e), b, "{a:?} -> {b:?}: {e:?}");
        }
    }

    #[test]
    fn edits_are_local() {
        let a = "x".repeat(1000) + "MIDDLE" + &"y".repeat(1000);
        let b = "x".repeat(1000) + "middle" + &"y".repeat(1000);
        let e = edits(&a, &b);
        assert!(e.iter().all(|e| e.at >= 1000 && e.at + e.delete <= 1006), "{e:?}");
        // Two separate changes stay two edits.
        let e = edits("aXbbbbbbbbbbbbYc", "aZbbbbbbbbbbbbWc");
        assert_eq!(e.len(), 2, "{e:?}");
        assert_eq!(apply("aXbbbbbbbbbbbbYc", &e), "aZbbbbbbbbbbbbWc");
    }

    #[test]
    fn big_middle_uses_lines() {
        let a: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let mut b = a.replace("line 500\n", "LINE 500\n");
        b.push_str("tail\n");
        let e = edits(&a, &b);
        assert_eq!(apply(&a, &e), b);
    }
}
