//! Small helpers: time, randomness, atomic files, host and user names.

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `n` random bytes from the operating system, as lowercase hex.
pub fn random_hex(n: usize) -> std::io::Result<String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(hex::encode(b))
}

/// 8 random bytes (for session and inbox ids).
pub fn random8() -> std::io::Result<[u8; 8]> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(b)
}

/// Writes `bytes` to `path` atomically with mode 0600: a temporary file in the same directory, fsync,
/// rename, fsync of the directory. Blocking: call it from `spawn_blocking` (the [`crate::persist`]
/// actor does).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("a state file has no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::other("a state file has no name"))?;
    let tmp = dir.join(format!(".{name}.{}.tmp", random_hex(6)?));
    let result = (|| {
        let mut f =
            crate::os::private_file(std::fs::OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Creates a directory (and its parents) and sets it to mode 0700.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    crate::os::set_mode(path, 0o700)
}

/// The host name, made into a valid machine name (`A-Z a-z 0-9 . _ -`, at most 64 bytes).
pub fn default_machine_name() -> String {
    let raw = crate::os::host_name();
    let raw = raw.split('.').next().unwrap_or("").to_string();
    sanitize_name(&raw, "machine")
}

/// Makes `raw` into a valid name ([`smurg_proto::types::validate_name`]) or returns `fallback`.
pub fn sanitize_name(raw: &str, fallback: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while s.starts_with(['.', '-']) {
        s.remove(0);
    }
    s.truncate(smurg_proto::types::MAX_NAME_LEN);
    if smurg_proto::types::validate_name(&s).is_ok() {
        s
    } else {
        fallback.to_string()
    }
}

/// The OS user name (`$USER`, `$LOGNAME`), for the local account when not logged in.
pub fn os_user_name() -> String {
    for k in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(k) {
            let v = v.trim().to_string();
            if smurg_proto::types::validate_member_name(&v).is_ok() {
                return v;
            }
        }
    }
    "me".to_string()
}

/// True when `folder` is the home folder `home` or holds it (both taken with their links resolved
/// when they exist): a folder in or above the home folder, where a Claude Code does not register by
/// itself and from which the plugin approves no file.
pub fn holds_home(folder: &Path, home: &Path) -> bool {
    let canon = |p: &Path| crate::os::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(home).starts_with(canon(folder))
}

/// The home folder: `$HOME` when it is set and not empty; on Windows `%USERPROFILE%` (a `HOME` that a
/// shell such as Git Bash sets is not looked at there, so that every program finds the same folder).
pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(HOME_VAR)
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
}

/// The variable that names the home folder.
pub const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// Compares two secrets in time independent of where they differ.
pub fn secret_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The first line of `text`, at most `max` characters.
pub fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let line = line.trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        let mut s: String = line.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitize_name("Ian's MacBook", "m"), "ian-s-macbook");
        assert_eq!(sanitize_name("--", "m"), "m");
        assert_eq!(sanitize_name("", "m"), "m");
        assert!(secret_eq("abc", "abc"));
        assert!(!secret_eq("abc", "abd"));
        assert!(!secret_eq("abc", "ab"));
        assert_eq!(first_line("\n  hello world \nnext", 5), "hell…");
    }

    #[test]
    fn atomic_write_mode() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b.json");
        write_atomic(&p, b"{}").unwrap();
        write_atomic(&p, b"{\"x\":1}").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"x\":1}");
        if cfg!(unix) {
            assert_eq!(crate::os::mode_of(&p), Some(0o600));
        }
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }
}
