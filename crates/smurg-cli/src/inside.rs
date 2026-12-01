//! Is this process running inside an agent's session? And which files may it read there?
//!
//! **A speed bump, not a boundary.** Sessions run as the same operating system user as the daemon,
//! so a determined agent can read `run/owner.token` itself, or start a process that is not a child of
//! its session. These checks stop the easy ways (`env -u SMURG_SESSION smurg inbox answer …`) and
//! accidents; the daemon refuses owner ops on a session's auth on its own, and the documents state
//! the real limit (an agent runs with the user's rights on this computer).

use crate::client::CliError;
use smurg_proto::ErrorCode;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The variables that mark a session (smurg's) or a Claude Code process.
const MARKERS: [&str; 5] = [
    "SMURG_SESSION",
    "SMURG_SESSION_TOKEN",
    "SMURG_SOCKET",
    "CLAUDECODE",
    "CLAUDE_PID",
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
    let mut pid = std::os::unix::process::parent_id();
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

/// The refusal of a people command inside a session.
pub fn owner_only() -> CliError {
    CliError::new(
        ErrorCode::OwnerOnly,
        "this command is for the person, not for an agent",
    )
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
        .filter_map(|d| std::fs::canonicalize(d).ok())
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
    let real = std::fs::canonicalize(path).map_err(cannot)?;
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
