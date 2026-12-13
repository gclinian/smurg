//! The environment of the person's login shell, for the daemon this app starts.
//!
//! An app started from the Finder or a desktop launcher does not have the environment of the person's terminal:
//! on macOS its `PATH` is `/usr/bin:/bin:/usr/sbin:/sbin`, so `claude` (usually in `~/.local/bin`) is not found,
//! and what the person's shell start-up files export for Claude Code (a proxy, an API key, a cloud profile) is
//! missing. The daemon passes its own environment on to every session, so the app asks the login shell once
//! (`$SHELL -l -i -c '… env -0 …'`) and gives the daemon it starts:
//!
//! - every variable of the login shell that the app itself does not have (the app's own always win), except
//!   `SMURG_*` (smurg's settings come from the app's environment only: the app has already chosen its state
//!   directory from them) and the shell's bookkeeping (`_`, `SHLVL`, `PWD`, `OLDPWD`);
//! - `PATH`: the login shell's when it contains every directory of the app's (the Finder case), otherwise the
//!   app's followed by the login shell's other directories.
//!
//! When the app has a terminal (it was started from one), its environment is already the person's and the
//! shell is not asked. When the shell cannot be asked (no `$SHELL`, a start-up file that hangs or fails), the
//! usual places of user programs that exist are added to `PATH` instead.
//!
//! Windows has no login shell to ask, and needs none: a program started from the Start menu or a link gets
//! the variables of the person's account and of the computer, `PATH` included, which is what a new terminal
//! gets too. There the daemon gets the app's environment as it is ([`daemon_additions`] is empty; see
//! [`crate::os::HAS_LOGIN_SHELL`]). The rest of this module is used on Unix only, and its tests run there.

use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// A variable to set on the daemon's command.
pub type Var = (OsString, OsString);

/// How long the login shell may take (its start-up files run).
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// The most bytes of the shell's output that are read.
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
/// Printed before and after the environment, so that whatever the start-up files print is ignored.
const MARK: &str = "__smurg_login_env_7c1e__";
/// Shells known to take `-l -i -c`; another shell is asked with `-l -c`.
const INTERACTIVE_SHELLS: [&str; 3] = ["zsh", "bash", "fish"];
/// Never taken from the login shell.
const SKIP: [&str; 4] = ["_", "SHLVL", "PWD", "OLDPWD"];
const SKIP_PREFIX: &str = "SMURG_";

/// What to add to the environment of the daemon this app starts (see the module). Asks the login shell, so it
/// may take up to [`SHELL_TIMEOUT`]; call it on a blocking thread, once.
pub fn daemon_additions() -> Vec<Var> {
    if !crate::os::HAS_LOGIN_SHELL {
        return Vec::new();
    }
    let own: Vec<Var> = std::env::vars_os().collect();
    if std::io::stdin().is_terminal() || std::io::stderr().is_terminal() {
        return Vec::new();
    }
    let login = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .and_then(|shell| ask_shell(&shell, SHELL_TIMEOUT));
    match login {
        Some(login) => additions(&own, &login),
        None => fallback_additions(&own, &usual_dirs(std::env::var_os("HOME").as_deref())),
    }
}

/// The value of `name` after `additions` are applied to this process's environment.
pub fn value_with(additions: &[Var], name: &str) -> Option<OsString> {
    additions
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var_os(name))
}

/// Runs the login shell and returns its environment, or `None` when it could not be asked.
pub fn ask_shell(shell: &Path, timeout: Duration) -> Option<Vec<Var>> {
    if !shell.is_absolute() {
        return None;
    }
    let name = shell.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let script = format!("printf '%s' {MARK}; /usr/bin/env -0; printf '%s' {MARK}");
    let mut command = Command::new(shell);
    command.arg("-l");
    if INTERACTIVE_SHELLS.contains(&name) {
        command.arg("-i");
    }
    command
        .arg("-c")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::os::own_group(&mut command);
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    // The reader is left behind when a program that a start-up file started keeps the pipe open.
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(MAX_OUTPUT).read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(timeout).ok();
    let _ = child.kill();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    parse_marked(&out?)
}

/// The variables between the two marks of [`ask_shell`]'s script (`NAME=value`, each ended by a NUL byte).
pub fn parse_marked(out: &[u8]) -> Option<Vec<Var>> {
    let mark = MARK.as_bytes();
    let find = |hay: &[u8]| hay.windows(mark.len()).position(|w| w == mark);
    let start = find(out)? + mark.len();
    let end = start + find(&out[start..])?;
    let vars: Vec<Var> = out[start..end]
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|b| *b == b'=')?;
            (eq > 0).then(|| (os(&entry[..eq]), os(&entry[eq + 1..])))
        })
        .collect();
    (!vars.is_empty()).then_some(vars)
}

#[cfg(unix)]
fn os(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes.to_vec())
}

#[cfg(not(unix))]
fn os(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

/// What the daemon gets on top of the app's own environment, given the login shell's.
pub fn additions(own: &[Var], login: &[Var]) -> Vec<Var> {
    let has = |name: &OsStr| own.iter().any(|(k, _)| k == name);
    let get = |vars: &[Var], name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let mut add: Vec<Var> = login
        .iter()
        .filter(|(k, _)| k != "PATH" && !has(k) && !skipped(k))
        .cloned()
        .collect();
    if let Some(login_path) = get(login, "PATH").filter(|p| !p.is_empty()) {
        let merged = match get(own, "PATH").filter(|p| !p.is_empty()) {
            Some(own_path) => merge_path(&own_path, &login_path),
            None => login_path,
        };
        if get(own, "PATH").as_ref() != Some(&merged) {
            add.push(("PATH".into(), merged));
        }
    }
    add
}

fn skipped(name: &OsStr) -> bool {
    match name.to_str() {
        Some(name) => SKIP.contains(&name) || name.starts_with(SKIP_PREFIX),
        None => false,
    }
}

/// The login shell's `PATH` when it has every directory of the app's; else the app's, then the login shell's
/// other directories.
pub fn merge_path(own: &OsStr, login: &OsStr) -> OsString {
    let own_dirs: Vec<PathBuf> = std::env::split_paths(own).collect();
    let login_dirs: Vec<PathBuf> = std::env::split_paths(login).collect();
    if own_dirs.iter().all(|d| login_dirs.contains(d)) {
        return login.to_os_string();
    }
    let mut dirs = own_dirs;
    for dir in login_dirs {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| own.to_os_string())
}

/// Where user programs usually are (Claude Code's own installer, Homebrew, `/usr/local`).
fn usual_dirs(home: Option<&OsStr>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        dirs.push(Path::new(home).join(".local").join("bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

/// Without a login shell to ask: the app's `PATH` followed by those of `dirs` that exist and are not in it.
pub fn fallback_additions(own: &[Var], dirs: &[PathBuf]) -> Vec<Var> {
    let own_path = own
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let mut all: Vec<PathBuf> = std::env::split_paths(&own_path).collect();
    let before = all.len();
    for dir in dirs {
        if dir.is_dir() && !all.contains(dir) {
            all.push(dir.clone());
        }
    }
    if all.len() == before {
        return Vec::new();
    }
    match std::env::join_paths(all) {
        Ok(path) => vec![("PATH".into(), path)],
        Err(_) => Vec::new(),
    }
}

// The rules are those of a Unix `PATH` (`:`) and a Unix shell; Windows does not use this module.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    /// A test's folder, removed when the test ends (also when it fails).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("smurg-desktop-env-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> Vec<Var> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    #[test]
    fn a_finder_path_is_replaced_by_the_login_shells() {
        let own = "/usr/bin:/bin:/usr/sbin:/sbin";
        let login = "/Users/ann/.local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin";
        assert_eq!(
            merge_path(OsStr::new(own), OsStr::new(login)),
            OsString::from(login)
        );
    }

    #[test]
    fn a_path_with_its_own_directories_keeps_them_first() {
        let merged = merge_path(
            OsStr::new("/custom/bin:/usr/bin"),
            OsStr::new("/home/ann/.local/bin:/usr/bin:/bin"),
        );
        assert_eq!(
            merged,
            OsString::from("/custom/bin:/usr/bin:/home/ann/.local/bin:/bin")
        );
    }

    #[test]
    fn the_apps_own_variables_win_and_missing_ones_are_filled_in() {
        let own = vars(&[
            ("HOME", "/Users/ann"),
            ("LANG", "en_US.UTF-8"),
            ("PATH", "/usr/bin:/bin"),
        ]);
        let login = vars(&[
            ("HOME", "/somewhere/else"),
            ("LANG", "zh_TW.UTF-8"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("PATH", "/Users/ann/.local/bin:/usr/bin:/bin"),
            ("SMURG_HOME", "/Users/ann/other-state"),
            ("SMURG_CLAUDE_BIN", "/x/claude"),
            ("SHLVL", "1"),
            ("PWD", "/Users/ann"),
            ("OLDPWD", "/"),
            ("_", "/usr/bin/env"),
        ]);
        assert_eq!(
            additions(&own, &login),
            vars(&[
                ("HTTPS_PROXY", "http://proxy:3128"),
                ("PATH", "/Users/ann/.local/bin:/usr/bin:/bin")
            ])
        );
    }

    #[test]
    fn nothing_is_added_when_the_login_shell_has_nothing_new() {
        let own = vars(&[("HOME", "/home/ann"), ("PATH", "/home/ann/.local/bin:/usr/bin")]);
        assert_eq!(additions(&own, &own), Vec::new());
        // A login shell without PATH leaves the app's alone.
        assert_eq!(additions(&own, &vars(&[("HOME", "/home/ann")])), Vec::new());
    }

    #[test]
    fn an_app_without_path_takes_the_login_shells() {
        let login = vars(&[("PATH", "/opt/homebrew/bin:/usr/bin")]);
        assert_eq!(additions(&[], &login), login);
    }

    #[test]
    fn only_what_is_between_the_marks_is_read() {
        let mut out = b"Last login: today\n".to_vec();
        out.extend_from_slice(MARK.as_bytes());
        out.extend_from_slice(b"PATH=/a:/b\0MULTI=line one\nline two\0EMPTY=\0=odd\0noequals\0");
        out.extend_from_slice(MARK.as_bytes());
        out.extend_from_slice(b"\nbye\n");
        assert_eq!(
            parse_marked(&out),
            Some(vars(&[
                ("PATH", "/a:/b"),
                ("MULTI", "line one\nline two"),
                ("EMPTY", "")
            ]))
        );
    }

    #[test]
    fn output_without_both_marks_is_refused() {
        assert_eq!(parse_marked(b"PATH=/a\0"), None);
        let mut one = MARK.as_bytes().to_vec();
        one.extend_from_slice(b"PATH=/a\0");
        assert_eq!(parse_marked(&one), None);
        let mut empty = MARK.as_bytes().to_vec();
        empty.extend_from_slice(MARK.as_bytes());
        assert_eq!(parse_marked(&empty), None);
    }

    #[test]
    fn the_fallback_adds_only_directories_that_exist_and_are_missing() {
        let dir = TempDir::new("fallback");
        let there = dir.path().join("bin");
        std::fs::create_dir(&there).unwrap();
        let missing = dir.path().join("nope");
        let own = vars(&[("PATH", "/usr/bin:/bin")]);
        let expected =
            std::env::join_paths([Path::new("/usr/bin"), Path::new("/bin"), there.as_path()]).unwrap();
        assert_eq!(
            fallback_additions(&own, &[there.clone(), missing.clone(), PathBuf::from("/usr/bin")]),
            vec![(OsString::from("PATH"), expected)]
        );
        assert_eq!(
            fallback_additions(&own, &[missing, PathBuf::from("/bin")]),
            Vec::new()
        );
    }

    /// A stand-in for a login shell: a script that ignores `-l -c` and does what its body says.
    #[cfg(unix)]
    fn fake_shell(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// `ask_shell`, tried again while the script file is still "busy" (another test thread forked while it was
    /// open for writing).
    #[cfg(unix)]
    fn ask(shell: &Path, timeout: Duration) -> Option<Vec<Var>> {
        for _ in 0..20 {
            if let Some(vars) = ask_shell(shell, timeout) {
                return Some(vars);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        None
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_is_asked_and_what_its_start_up_prints_is_ignored() {
        let dir = TempDir::new("asked");
        // The script runs the `-c` argument (the third one) after its "start-up files" changed the environment.
        let shell = fake_shell(
            dir.path(),
            "mysh",
            "echo 'Welcome back'\nexport PATH=\"/login/bin:$PATH\"\nexport FROM_RC='two\nlines'\nexec /bin/sh -c \"$3\"",
        );
        let vars = ask(&shell, Duration::from_secs(10)).expect("the shell answers");
        let get = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        assert!(get("PATH").unwrap().to_string_lossy().starts_with("/login/bin:"));
        assert_eq!(get("FROM_RC"), Some(OsString::from("two\nlines")));
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_hangs_or_fails_gives_nothing() {
        let dir = TempDir::new("hangs");
        let hangs = fake_shell(dir.path(), "hangs", "exec sleep 30");
        let started = std::time::Instant::now();
        assert_eq!(ask_shell(&hangs, Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let fails = fake_shell(dir.path(), "fails", "echo 'rc file error'; exit 3");
        assert_eq!(ask_shell(&fails, Duration::from_secs(5)), None);
        assert_eq!(
            ask_shell(Path::new("relative/sh"), Duration::from_millis(100)),
            None
        );
        assert_eq!(
            ask_shell(&dir.path().join("missing"), Duration::from_millis(100)),
            None
        );
    }
}
