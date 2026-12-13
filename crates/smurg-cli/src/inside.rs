//! Where a `--body-file` may come from inside a session (V8). Nothing here refuses a people command.
//!
//! **A speed bump, not a boundary.** Sessions run as the same operating system user as the daemon, so
//! a determined agent can read any file of that user; this stops the easy ways and accidents.

use crate::client::CliError;
use smurg_proto::ErrorCode;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The variables that mark a session (smurg's) or an agent's process: Claude Code's, and those Codex
/// and Antigravity give the commands they run (section 7b).
const MARKERS: [&str; 7] = [
    "SMURG_SESSION",
    "SMURG_SESSION_TOKEN",
    "SMURG_SOCKET",
    "CLAUDECODE",
    "CLAUDE_PID",
    "CODEX_THREAD_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
];

/// How far up the process tree to look at most.
#[cfg(target_os = "linux")]
const MAX_ANCESTORS: usize = 64;
/// The most bytes of one `/proc/<pid>/environ` read.
#[cfg(target_os = "linux")]
const MAX_ENVIRON: u64 = 1024 * 1024;

/// True when this process runs inside a session: one of [`MARKERS`] is set (even empty: an agent
/// that empties a variable has not left its session), or an ancestor process has `SMURG_SESSION`
/// in its environment (Linux; elsewhere only the variables are checked).
pub fn in_session() -> bool {
    MARKERS.iter().any(|k| std::env::var_os(k).is_some()) || ancestor_in_session()
}

#[cfg(target_os = "linux")]
fn ancestor_in_session() -> bool {
    let mut pid = std::process::id();
    if let Some(parent) = smurg_daemon::os::parent_id() {
        pid = parent;
    }
    for _ in 0..MAX_ANCESTORS {
        if pid <= 1 {
            return false;
        }
        if environ_has_session(pid) {
            return true;
        }
        match parent_of(pid) {
            Some(p) if p != pid => pid = p,
            _ => return false,
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn ancestor_in_session() -> bool {
    false
}

/// The parent of `pid`, from `/proc/<pid>/stat` (the field after the state, after the last `)`).
#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// True when `/proc/<pid>/environ` can be read and names `SMURG_SESSION` (unreadable: false).
#[cfg(target_os = "linux")]
fn environ_has_session(pid: u32) -> bool {
    let Ok(f) = std::fs::File::open(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let mut buf = Vec::new();
    if f.take(MAX_ENVIRON).read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.split(|b| *b == 0).any(|e| e.starts_with(b"SMURG_SESSION="))
}

/// The folders a `--body-file` / `--spec-file` may be in when the command runs inside a session:
/// the working directory tree, the temporary directory (`$TMPDIR`, the system's, and `/tmp`, which on
/// macOS is a different folder from `$TMPDIR` and is where agents often write) and
/// `$CLAUDE_CODE_TMPDIR`. Canonical; the ones that do not exist are left out.
fn allowed_roots() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(d) = std::env::current_dir() {
        v.push(d);
    }
    v.push(std::env::temp_dir());
    v.push(PathBuf::from("/tmp"));
    for k in ["TMPDIR", "CLAUDE_CODE_TMPDIR"] {
        if let Some(d) = std::env::var_os(k).filter(|d| !d.is_empty()) {
            v.push(PathBuf::from(d));
        }
    }
    v.into_iter()
        .filter_map(|d| smurg_daemon::os::canonicalize(d).ok())
        .collect()
}

/// Reads a text file for `--<what>-file`: at most `max` bytes (checked before the whole file is
/// read), UTF-8. Inside a session the real path (links resolved) must be in [`allowed_roots`].
pub fn read_text_file(path: &Path, what: &str, max: usize) -> Result<String, CliError> {
    let cannot = |e: std::io::Error| {
        CliError::new(
            ErrorCode::BadRequest,
            format!("cannot read the {what} file {}: {e}", path.display()),
        )
    };
    let real = smurg_daemon::os::canonicalize(path).map_err(cannot)?;
    if in_session() && !allowed_roots().iter().any(|r| real.starts_with(r)) {
        return Err(CliError::new(
            ErrorCode::Forbidden,
            format!(
                "inside a session the {what} file must be in the working directory, the temporary \
                 directory ($TMPDIR) or $CLAUDE_CODE_TMPDIR; {} is not",
                path.display()
            ),
        ));
    }
    let f = std::fs::File::open(&real).map_err(cannot)?;
    let meta = f.metadata().map_err(cannot)?;
    if !meta.is_file() {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            format!("the {what} file {} is not a regular file", path.display()),
        ));
    }
    if meta.len() > max as u64 {
        return Err(too_large(what, max));
    }
    read_limited(f, what, max)
}

/// Reads at most `max` bytes of UTF-8 text from a reader (`too_large` beyond).
pub fn read_limited(r: impl Read, what: &str, max: usize) -> Result<String, CliError> {
    let mut buf = Vec::new();
    r.take(max as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| CliError::new(ErrorCode::BadRequest, format!("cannot read the {what}: {e}")))?;
    if buf.len() > max {
        return Err(too_large(what, max));
    }
    String::from_utf8(buf)
        .map_err(|_| CliError::new(ErrorCode::BadRequest, format!("the {what} is not UTF-8 text")))
}

fn too_large(what: &str, max: usize) -> CliError {
    CliError::new(
        ErrorCode::TooLarge,
        format!("the {what} is over {} KiB", max / 1024),
    )
}
