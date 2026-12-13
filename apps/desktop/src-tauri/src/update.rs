//! Whether a newer smurg release exists (the `check_update` command). The shell has no HTTP client and the
//! webview no network: the shell asks the smurg it would start as the daemon ([`find_smurg`]) `update --check
//! --json`, which runs the installer that smurg carries; it asks GitHub for the newest release
//! (`https://github.com/gclinian/smurg/releases/latest`) and downloads nothing. The answer says where the newest
//! app is downloaded: the site's `/download/<name>` addresses follow the newest release.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::os;
use crate::supervisor::{find_smurg, no_smurg_message};

/// This app's version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// How long `smurg update --check --json` may take before it is stopped.
pub const CHECK_LIMIT: Duration = Duration::from_secs(30);
/// Where the downloads are when this platform has none of its own.
const SITE: &str = "https://smurg.ai/";
const RELEASE_NOTES: &str = "https://github.com/gclinian/smurg/releases/tag/v";

/// What the webview is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    /// This app's version.
    pub current: String,
    /// The newest release's version, when it could be read.
    pub newest: Option<String>,
    /// `newest` is above `current`.
    pub available: bool,
    /// Where the newest app for this computer is downloaded (an https address).
    pub download: String,
    /// The newest release's page, when `newest` is known.
    pub notes: Option<String>,
}

/// `X.Y.Z` as three numbers. A suffix after the third number (`-rc.1`) is ignored; anything else is `None`.
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.splitn(3, '.');
    let number = |s: &str| -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let rest = parts.next()?;
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    if end < rest.len() && !rest[end..].starts_with(['-', '+']) {
        return None;
    }
    Some((major, minor, number(&rest[..end])?))
}

/// True when `newest` is a higher `X.Y.Z` than `current` (false when either cannot be read).
pub fn is_newer(newest: &str, current: &str) -> bool {
    matches!((parse_version(newest), parse_version(current)), (Some(n), Some(c)) if n > c)
}

/// The site's download name of the app for an (os, arch) as Rust names them (`std::env::consts`), and whether
/// this app runs from an AppImage. `None` for a platform without a download of its own.
pub fn download_name(os: &str, arch: &str, appimage: bool) -> Option<String> {
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let (os, kind) = match (os, arch) {
        ("macos", _) => ("darwin", "dmg"),
        ("linux", _) if appimage => ("linux", "AppImage"),
        ("linux", _) => ("linux", "deb"),
        // One installer for 64-bit Windows on x86-64 (Windows on ARM runs it through its emulation).
        ("windows", "x64") => ("windows", "setup.exe"),
        _ => return None,
    };
    let separator = if os == "windows" { '-' } else { '.' };
    Some(format!("smurg-desktop-{os}-{arch}{separator}{kind}"))
}

/// The address of a download name, or the site when there is none.
pub fn download_url(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("https://smurg.ai/download/{name}"),
        None => SITE.to_owned(),
    }
}

/// True when this app runs from a mounted AppImage: `$APPDIR` is a folder that holds this executable. The bare
/// `APPIMAGE` variable says nothing: a program started from an AppImage hands it to every child.
fn runs_from_appimage() -> bool {
    let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    std::env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .and_then(|dir| std::fs::canonicalize(dir).ok())
        .is_some_and(|dir| exe.starts_with(dir))
}

/// The download address for this computer.
pub fn download_here() -> String {
    let name = download_name(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(target_os = "linux") && runs_from_appimage(),
    );
    download_url(name.as_deref())
}

/// The answer for this app's version `current` and the newest release's.
pub fn info_for(current: &str, newest: Option<String>, download: String) -> UpdateInfo {
    UpdateInfo {
        current: current.to_owned(),
        available: newest.as_deref().is_some_and(|n| is_newer(n, current)),
        notes: newest.as_ref().map(|n| format!("{RELEASE_NOTES}{n}")),
        newest,
        download,
    }
}

/// The newest release in the JSON of `smurg update --check --json`: `newest`, or `to` from a smurg that does
/// not say `newest` yet (it is there only when a newer one exists).
pub fn newest_in_report(json: &str) -> Result<Option<String>, String> {
    let report: Value =
        serde_json::from_str(json.trim()).map_err(|e| format!("its answer could not be read: {e}"))?;
    let newest = ["newest", "to"]
        .iter()
        .find_map(|key| report.get(key).and_then(Value::as_str));
    match newest {
        None => Ok(None),
        Some(v) if parse_version(v).is_some() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_graphic()) => {
            Ok(Some(v.to_owned()))
        }
        Some(v) => Err(format!("it named a release that is not a version: {v:?}")),
    }
}

/// Why `update --check` failed, from what it wrote: the installer's own line when there is one, else smurg's
/// `error:` line, else the last line.
fn failure_of(stderr: &str, status: std::process::ExitStatus) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if let Some(line) = lines.iter().find_map(|l| l.strip_prefix("smurg install: ")) {
        return line.to_owned();
    }
    if let Some(line) = lines.iter().rev().find_map(|l| l.strip_prefix("error: ")) {
        // "error: <code>: <message>"
        return line.split_once(": ").map_or(line, |(_, m)| m).to_owned();
    }
    match lines.last() {
        Some(line) => (*line).to_owned(),
        None => format!("smurg update --check failed ({status})"),
    }
}

/// Reads at most 64 KiB of a pipe on a thread of its own (a child that writes more than a pipe holds would
/// otherwise wait for us while we wait for it).
fn read_on_thread(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(64 * 1024).read_to_string(&mut text);
        }
        text
    })
}

/// Runs `<smurg> update --check --json` (stdin null, its output captured, in a process group of its own, on
/// Windows without a console window) and returns the newest release's version. Stopped after `limit`, with
/// everything it started ([`os::stop_tree`]).
pub fn ask_newest(smurg: &Path, limit: Duration) -> Result<Option<String>, String> {
    let mut command = Command::new(smurg);
    command
        .args(["update", "--check", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    os::own_group(&mut command);
    // ETXTBSY: another thread of this process forked while the file was open for writing (a file just
    // written, as in tests); the next try works.
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("{} could not be run: {e}", smurg.display())),
        }
    };
    let out = read_on_thread(child.stdout.take());
    let err = read_on_thread(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                os::stop_tree(&mut child);
                return Err(format!(
                    "no answer within {} s (is this computer online?)",
                    limit.as_secs().max(1)
                ));
            }
            Err(e) => {
                os::stop_tree(&mut child);
                return Err(format!("could not wait for {}: {e}", smurg.display()));
            }
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if !status.success() {
        return Err(failure_of(&err, status));
    }
    newest_in_report(&out)
}

/// The check, with the smurg it asks and the time limit given (tests).
pub fn check_with(smurg: &Path, limit: Duration) -> Result<UpdateInfo, String> {
    let newest = ask_newest(smurg, limit)?;
    Ok(info_for(APP_VERSION, newest, download_here()))
}

/// The check: asks the smurg the shell would start ([`find_smurg`]). Blocks for up to [`CHECK_LIMIT`].
pub fn check() -> Result<UpdateInfo, String> {
    let smurg = find_smurg().map_err(|rejected| no_smurg_message(&rejected))?;
    check_with(&smurg, CHECK_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::path::PathBuf;

    #[test]
    fn versions_compare_as_three_numbers() {
        assert_eq!(parse_version("0.8.5"), Some((0, 8, 5)));
        assert_eq!(parse_version("0.8.12-rc.1"), Some((0, 8, 12)));
        assert_eq!(parse_version("1.10.0+build"), Some((1, 10, 0)));
        for bad in [
            "", "0.8", "0.8.", "a.b.c", "0.8.5x", "0..5", "v0.8.5", "0.8.-1", " 0.8.5",
        ] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
        assert!(is_newer("0.8.6", "0.8.5"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.8.5", "0.8.5"));
        assert!(!is_newer("0.8.4", "0.8.5"));
        assert!(!is_newer("garbage", "0.8.5"));
        assert!(!is_newer("0.8.6", "garbage"));
    }

    #[test]
    fn each_platform_has_its_download() {
        let cases = [
            ("macos", "aarch64", false, Some("smurg-desktop-darwin-arm64.dmg")),
            ("macos", "x86_64", false, Some("smurg-desktop-darwin-x64.dmg")),
            ("macos", "aarch64", true, Some("smurg-desktop-darwin-arm64.dmg")),
            ("linux", "x86_64", false, Some("smurg-desktop-linux-x64.deb")),
            ("linux", "aarch64", false, Some("smurg-desktop-linux-arm64.deb")),
            ("linux", "x86_64", true, Some("smurg-desktop-linux-x64.AppImage")),
            (
                "linux",
                "aarch64",
                true,
                Some("smurg-desktop-linux-arm64.AppImage"),
            ),
            (
                "windows",
                "x86_64",
                false,
                Some("smurg-desktop-windows-x64-setup.exe"),
            ),
            ("windows", "aarch64", false, None),
            ("linux", "riscv64", false, None),
            ("freebsd", "x86_64", false, None),
        ];
        for (os, arch, appimage, want) in cases {
            assert_eq!(
                download_name(os, arch, appimage).as_deref(),
                want,
                "{os} {arch} {appimage}"
            );
        }
        assert_eq!(
            download_url(Some("smurg-desktop-linux-x64.deb")),
            "https://smurg.ai/download/smurg-desktop-linux-x64.deb"
        );
        assert_eq!(download_url(None), "https://smurg.ai/");
        assert!(crate::browser_url_ok(&download_here()), "{}", download_here());
    }

    #[test]
    fn the_answer_for_a_newer_the_same_and_no_release() {
        let newer = info_for("0.8.5", Some("0.8.6".into()), "https://smurg.ai/".into());
        assert_eq!(
            serde_json::to_value(&newer).unwrap(),
            serde_json::json!({
                "current": "0.8.5",
                "newest": "0.8.6",
                "available": true,
                "download": "https://smurg.ai/",
                "notes": "https://github.com/gclinian/smurg/releases/tag/v0.8.6",
            })
        );
        let same = info_for("0.8.5", Some("0.8.5".into()), String::new());
        assert!(!same.available);
        let older = info_for("0.8.5", Some("0.8.4".into()), String::new());
        assert!(!older.available);
        let none = info_for("0.8.5", None, String::new());
        assert!(!none.available && none.notes.is_none());
    }

    #[test]
    fn reads_the_report_of_update_check() {
        let report = |newest: &str| {
            format!(
                r#"{{"from": "0.8.5", "to": "0.8.6", "newest": {newest}, "updated": false, "command": "/x/smurg", "daemon": "unchanged"}}"#
            )
        };
        assert_eq!(newest_in_report(&report("\"0.8.6\"")), Ok(Some("0.8.6".into())));
        // Up to date: no `to`, `newest` is this version.
        assert_eq!(
            newest_in_report(r#"{"from": "0.8.5", "newest": "0.8.5", "updated": false}"#),
            Ok(Some("0.8.5".into()))
        );
        // A smurg that does not say `newest`: `to` when there is a newer one, else nothing.
        assert_eq!(
            newest_in_report(r#"{"from": "0.8.5", "to": "0.8.6", "updated": false}"#),
            Ok(Some("0.8.6".into()))
        );
        assert_eq!(
            newest_in_report(r#"{"from": "0.8.5", "updated": false}"#),
            Ok(None)
        );
        assert!(newest_in_report("not json").is_err());
        assert!(newest_in_report(&report("\"0.8.6/../../x\"")).is_err());
        assert!(newest_in_report(&report("\"0.8.6 \\n\"")).is_err());
    }

    // The stand-ins below are shell scripts: these tests run on Unix. On Windows the check of the real
    // smurg.exe runs in tests/real_daemon.rs.

    /// A test's folder, removed when the test ends.
    #[cfg(unix)]
    struct TestDir(PathBuf);

    #[cfg(unix)]
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A stand-in `smurg`: a shell script with `body`, in a folder of its own.
    #[cfg(unix)]
    fn stand_in(name: &str, body: &str) -> (TestDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("smurg-desktop-update-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("smurg");
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (TestDir(dir), path)
    }

    #[cfg(unix)]
    #[test]
    fn asks_the_smurg_it_found() {
        // Answers only `update --check --json`, and only without a terminal on stdin.
        let (_dir, smurg) = stand_in(
            "newer",
            r#"[ "$*" = "update --check --json" ] || { echo "error: bad_request: called with $*" >&2; exit 2; }
[ -t 0 ] && { echo "error: internal: stdin is a terminal" >&2; exit 3; }
printf '%s\n' '{"from": "0.8.5", "to": "99.0.0", "newest": "99.0.0", "updated": false, "command": "/x", "daemon": "unchanged"}'
"#,
        );
        let info = check_with(&smurg, Duration::from_secs(10)).unwrap();
        assert_eq!(info.current, APP_VERSION);
        assert_eq!(info.newest.as_deref(), Some("99.0.0"));
        assert!(info.available);
        assert_eq!(
            info.notes.as_deref(),
            Some("https://github.com/gclinian/smurg/releases/tag/v99.0.0")
        );
        assert_eq!(info.download, download_here());

        let (_dir, same) = stand_in(
            "same",
            &format!("printf '%s\\n' '{{\"from\": \"{APP_VERSION}\", \"newest\": \"{APP_VERSION}\"}}'\n"),
        );
        let info = check_with(&same, Duration::from_secs(10)).unwrap();
        assert!(!info.available);
        assert_eq!(info.newest.as_deref(), Some(APP_VERSION));
    }

    #[cfg(unix)]
    #[test]
    fn says_why_the_check_failed() {
        let (_dir, offline) = stand_in(
            "offline",
            "echo 'smurg install: the newest release could not be found at https://github.com/gclinian/smurg/releases/latest' >&2\n\
             echo 'error: unavailable: the check did not finish (the line above says why)' >&2\nexit 1\n",
        );
        assert_eq!(
            check_with(&offline, Duration::from_secs(10)),
            Err(
                "the newest release could not be found at https://github.com/gclinian/smurg/releases/latest"
                    .into()
            )
        );
        let (_dir, refused) = stand_in("refused", "echo 'error: bad_request: no' >&2\nexit 1\n");
        assert_eq!(check_with(&refused, Duration::from_secs(10)), Err("no".into()));
        let (_dir, silent) = stand_in("silent", "exit 4\n");
        let error = check_with(&silent, Duration::from_secs(10)).unwrap_err();
        assert!(error.contains("failed"), "{error}");
        let (_dir, garbled) = stand_in("garbled", "echo 'not json'\n");
        assert!(check_with(&garbled, Duration::from_secs(10)).is_err());
        let missing =
            std::env::temp_dir().join(format!("smurg-desktop-update-{}-none/smurg", std::process::id()));
        let error = check_with(&missing, Duration::from_secs(10)).unwrap_err();
        assert!(error.contains("could not be run"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn stops_a_check_that_takes_too_long() {
        // The stand-in starts a child that keeps the pipes open: both are stopped.
        let (dir, slow) = stand_in(
            "slow",
            "sleep 30 &\necho $! > \"$(dirname \"$0\")/child\"\nwait\necho '{\"newest\": \"99.0.0\"}'\n",
        );
        let started = Instant::now();
        let error = check_with(&slow, Duration::from_millis(500)).unwrap_err();
        assert!(error.contains("no answer within"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let child = std::fs::read_to_string(dir.0.join("child")).unwrap();
        // Signal 0 only asks whether it is there; an ended child may be a zombie for a moment.
        let alive = || {
            Command::new("kill")
                .args(["-0", child.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let until = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(), "the stand-in's sleep {} still runs", child.trim());
    }
}
