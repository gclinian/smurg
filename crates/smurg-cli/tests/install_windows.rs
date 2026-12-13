//! `scripts/install.ps1`, the installer that `irm https://smurg.ai/install.ps1 | iex` runs, and
//! `smurg update` and `smurg uninstall` on Windows, against a release served from this computer: a
//! small HTTP server with the addresses of GitHub's releases, and an archive whose `smurg.exe` is the
//! one this workspace built. (`crates/smurg-site/tests/install.rs` does the same for `install.sh`.)
//!
//! The installer runs the way a person runs it, as text that PowerShell reads and not as a file, and
//! under the execution policy `Restricted`, which a new Windows has and which lets no script file
//! run. `smurg update` and `smurg uninstall` start their PowerShell under the same policy.
//!
//! Every run has `SMURG_NO_PATH` set, except in one test that runs only on a CI runner: no test
//! changes the PATH of a person's account.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
/// The version of the built `smurg.exe`: the only one a release of these tests can truly hold.
const BUILT: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = "windows-x64";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1")
}

fn powershell() -> Command {
    let mut c = Command::new("powershell");
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
    c
}

/// Runs a PowerShell text with `vars` and gives what it printed.
fn ps(text: &str, vars: &[(&str, &Path)]) -> String {
    let mut c = powershell();
    c.args(["-Command", text]);
    for (k, v) in vars {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    assert!(o.status.success(), "{text}: {}", said(&o));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn sha256(file: &Path) -> String {
    ps(
        "(Get-FileHash -Algorithm SHA256 -LiteralPath $env:T_FILE).Hash.ToLowerInvariant()",
        &[("T_FILE", file)],
    )
}

/// The bytes of `smurg-<version>-windows-x64.zip` holding the built `smurg.exe`.
fn archive(version: &str) -> Vec<u8> {
    let tmp = tempfile::tempdir().unwrap();
    let name = format!("smurg-{version}-{TARGET}");
    let dir = tmp.path().join(&name);
    std::fs::create_dir(&dir).unwrap();
    std::fs::copy(SMURG, dir.join("smurg.exe")).unwrap();
    std::fs::write(dir.join("LICENSE"), "MIT").unwrap();
    let file = tmp.path().join("a.zip");
    ps(
        "Compress-Archive -LiteralPath $env:T_DIR -DestinationPath $env:T_FILE",
        &[("T_DIR", &dir), ("T_FILE", &file)],
    );
    std::fs::read(file).unwrap()
}

/// The releases, served on 127.0.0.1 the way GitHub serves them: `latest` redirects to the newest
/// tag, `download/v<version>/<file>` is a file.
struct Releases {
    port: u16,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

impl Releases {
    fn start(newest: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
        let f = files.clone();
        let newest = newest.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(first)) = lines.next() else { continue };
                for line in lines {
                    if line.map(|l| l.is_empty()).unwrap_or(true) {
                        break;
                    }
                }
                let mut parts = first.split(' ');
                let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let head = method == "HEAD";
                let answer: Vec<u8> = if path == "/releases/latest" {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: /releases/tag/v{newest}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes()
                } else if path.starts_with("/releases/tag/") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else if let Some(body) = f.lock().unwrap().get(path) {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    if !head {
                        out.extend_from_slice(body);
                    }
                    out
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                };
                let _ = stream.write_all(&answer);
            }
        });
        Self { port, files }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/releases", self.port)
    }

    /// Publishes `version` with an archive of the built command, and a `SHA256SUMS` that lists it.
    fn publish(&self, version: &str) {
        let name = format!("smurg-{version}-{TARGET}.zip");
        let bytes = archive(version);
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(&name), &bytes).unwrap();
        let sums = format!(
            "{}  smurg-{version}-linux-x64.tar.gz\n{}  {name}\n",
            "0".repeat(64),
            sha256(&tmp.path().join(&name))
        );
        self.put(version, &name, bytes);
        self.put(version, "SHA256SUMS", sums.into_bytes());
    }

    fn put(&self, version: &str, name: &str, bytes: Vec<u8>) {
        self.files
            .lock()
            .unwrap()
            .insert(format!("/releases/download/v{version}/{name}"), bytes);
    }
}

/// A command without the variables of smurg and of an agent, with this test's releases.
fn clean(mut c: Command, releases: &Releases) -> Command {
    for (k, _) in std::env::vars_os() {
        if let Some(k) = k.to_str()
            && (k.starts_with("SMURG_") || k.starts_with("CLAUDE") || k.starts_with("CODEX_"))
        {
            c.env_remove(k);
        }
    }
    c.env("SMURG_RELEASES", releases.address())
        .env("SMURG_NO_PATH", "1")
        // The policy of every PowerShell that this command starts, unless it is given another.
        .env("PSExecutionPolicyPreference", "Restricted")
        .stdin(Stdio::null());
    c
}

/// What `irm https://smurg.ai/install.ps1 | iex` does with the installer's text, which comes on the
/// standard input here; then an exit code, and an error's message alone on the standard error.
const AS_PASTED: &str = "try { Invoke-Expression ([Console]::In.ReadToEnd()); exit 0 } \
     catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }";

/// One run of the installer with these variables; `SMURG_NO_PATH` is set unless `path`.
fn install_with(releases: &Releases, dir: &Path, vars: &[(&str, &str)], path: bool) -> Output {
    let mut c = powershell();
    c.args(["-ExecutionPolicy", "Restricted", "-Command", AS_PASTED]);
    let mut c = clean(c, releases);
    c.env("SMURG_INSTALL_DIR", dir);
    if path {
        c.env_remove("SMURG_NO_PATH");
    }
    for (k, v) in vars {
        c.env(k, v);
    }
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // PowerShell reads all of it before it runs any of it.
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&std::fs::read(script()).unwrap()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// One run of the installer with these variables, which leaves the PATH of the account alone.
fn install(releases: &Releases, dir: &Path, vars: &[(&str, &str)]) -> Output {
    install_with(releases, dir, vars, false)
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The files of `dir`, by name.
fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    all.sort();
    all
}

#[test]
fn installs_the_newest_release_and_says_what_is_next() {
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("my bin");

    let o = install(&releases, &dir, &[]);
    assert!(o.status.success(), "{}", said(&o));
    let text = stdout(&o);
    let exe = dir.join("smurg.exe");
    assert!(
        text.contains(&format!("Installed: {} (smurg {BUILT} ", exe.display())),
        "{text}"
    );
    assert!(text.contains("is not on your PATH"), "{text}");
    assert!(text.contains(&format!("Next: {} setup", exe.display())), "{text}");
    assert_eq!(names(&dir), ["smurg.exe"]);
    let v = Command::new(&exe).arg("version").output().unwrap();
    assert!(stdout(&v).starts_with(&format!("smurg {BUILT} ")), "{}", said(&v));

    // Again, over the file that is there: one file, nothing set aside.
    let o = install(&releases, &dir, &[]);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(names(&dir), ["smurg.exe"]);
}

#[test]
fn a_wrong_checksum_or_a_missing_entry_installs_nothing() {
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");

    let name = format!("smurg-{BUILT}-{TARGET}.zip");
    releases.put(
        BUILT,
        "SHA256SUMS",
        format!("{}  {name}\n", "1".repeat(64)).into_bytes(),
    );
    let o = install(&releases, &dir, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("smurg install: the checksum of"), "{err}");
    assert!(err.contains("nothing was installed"), "{err}");
    assert!(names(&dir).is_empty(), "{:?}", names(&dir));

    releases.put(BUILT, "SHA256SUMS", b"abc  another-file.zip\n".to_vec());
    let o = install(&releases, &dir, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("does not list"), "{err}");
    assert!(names(&dir).is_empty(), "{:?}", names(&dir));
}

#[test]
fn a_release_that_is_not_what_it_says_installs_nothing() {
    // The newest release is named 99.0.0, but its program is the built one.
    let releases = Releases::start("99.0.0");
    releases.publish("99.0.0");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");
    let o = install(&releases, &dir, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("not smurg 99.0.0"), "{err}");
    assert!(names(&dir).is_empty(), "{:?}", names(&dir));

    // A version from before the first file for Windows, and one that is no version.
    let o = install(&releases, &dir, &[("SMURG_VERSION", "0.8.0")]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("files for Windows from"),
        "{}",
        said(&o)
    );
    let o = install(&releases, &dir, &[("SMURG_VERSION", "1.2")]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let o = install(&releases, Path::new("relative\\bin"), &[]);
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("must be a full path"),
        "{}",
        said(&o)
    );
}

#[test]
fn the_update_mode_installs_only_a_newer_release() {
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");

    let o = install(&releases, &dir, &[("SMURG_UPDATE", BUILT)]);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(
        stdout(&o).trim(),
        format!("Up to date: smurg {BUILT} (the newest release is {BUILT})")
    );
    assert!(names(&dir).is_empty());

    let o = install(
        &releases,
        &dir,
        &[("SMURG_UPDATE", "0.0.1"), ("SMURG_UPDATE_CHECK", "1")],
    );
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(
        stdout(&o).trim(),
        format!("Available: smurg {BUILT} (this is 0.0.1). To install it: smurg update")
    );
    assert!(names(&dir).is_empty());

    // An update prints the lines up to "Installed:" and leaves the rest to `smurg update`.
    let o = install(&releases, &dir, &[("SMURG_UPDATE", "0.0.1")]);
    assert!(o.status.success(), "{}", said(&o));
    let text = stdout(&o);
    let last = text.lines().last().unwrap_or_default();
    assert!(last.starts_with("Installed: "), "{text}");
    assert!(!text.contains("Next:"), "{text}");
    assert_eq!(names(&dir), ["smurg.exe"]);
}

/// A copy of the built command that runs (it waits on its input) while it is replaced.
#[test]
fn a_command_that_runs_is_set_aside_and_removed_by_the_next_install() {
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join("smurg.exe");
    // Any program that keeps running serves: Windows locks the file of each.
    std::fs::copy(env!("CARGO_BIN_EXE_smurg-test-claude"), &exe).unwrap();
    let mut running = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let o = install(&releases, &dir, &[]);
    let after = names(&dir);
    let _ = running.kill();
    let _ = running.wait();
    assert!(o.status.success(), "{}", said(&o));
    // The new file is in place, and the old one waits under another name.
    let v = Command::new(&exe).arg("version").output().unwrap();
    assert!(stdout(&v).starts_with(&format!("smurg {BUILT} ")), "{}", said(&v));
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(
        after
            .iter()
            .any(|n| n.starts_with("smurg.exe.") && n.ends_with(".old")),
        "{after:?}"
    );

    // Nothing runs the old file now: the next install removes it.
    let o = install(&releases, &dir, &[]);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(names(&dir), ["smurg.exe"]);
}

/// `smurg update --check` and a failing `smurg update` of the built command, in a folder of its own.
#[test]
fn smurg_update_runs_the_installer_it_carries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join("smurg.exe");
    std::fs::copy(SMURG, &exe).unwrap();
    let home = tmp.path().join("h");
    let smurg = |releases: &Releases, args: &[&str]| {
        let mut c = Command::new(&exe);
        c.args(args);
        let mut c = clean(c, releases);
        c.env("SMURG_HOME", &home);
        c.output().unwrap()
    };

    // The newest release is this one.
    let same = Releases::start(BUILT);
    same.publish(BUILT);
    let o = smurg(&same, &["update", "--check"]);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(
        stdout(&o).trim(),
        format!("Up to date: smurg {BUILT} (the newest release is {BUILT})")
    );
    let o = smurg(&same, &["update"]);
    assert!(o.status.success(), "{}", said(&o));
    assert!(stdout(&o).contains("Up to date: "), "{}", said(&o));

    // A newer one exists. Its file here is not what it says, so the update stops and replaces nothing.
    let newer = Releases::start("99.0.0");
    newer.publish("99.0.0");
    let o = smurg(&newer, &["update", "--check", "--json"]);
    assert!(o.status.success(), "{}", said(&o));
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["to"], "99.0.0", "{report}");
    assert_eq!(report["updated"], false, "{report}");
    let o = smurg(&newer, &["update"]);
    assert!(!o.status.success(), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("not smurg 99.0.0"), "{err}");
    assert!(err.contains("the command was not replaced"), "{err}");
    assert_eq!(names(&dir), ["smurg.exe"]);
    let v = Command::new(&exe).arg("version").output().unwrap();
    assert!(stdout(&v).starts_with(&format!("smurg {BUILT} ")), "{}", said(&v));
}

/// `smurg uninstall --yes` of a command in a folder of its own: the state folder goes, the command
/// is no command at once, and its file is gone a moment later.
#[test]
fn smurg_uninstall_removes_its_own_file() {
    let releases = Releases::start(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join("smurg.exe");
    std::fs::copy(SMURG, &exe).unwrap();
    let home = tmp.path().join("h");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("config.json"), "{}").unwrap();
    let smurg = |args: &[&str]| {
        let mut c = Command::new(&exe);
        c.args(args);
        let mut c = clean(c, &releases);
        // No agent's command is found: no real plugin list is touched.
        c.env("SMURG_HOME", &home)
            .env("SMURG_CLAUDE_BIN", "smurg-test-no-such-claude")
            .env("SMURG_CODEX_BIN", "smurg-test-no-such-codex")
            .env("SMURG_AGY_BIN", "smurg-test-no-such-agy");
        c.output().unwrap()
    };

    let o = smurg(&["uninstall"]);
    assert!(o.status.success(), "{}", said(&o));
    assert!(stdout(&o).contains("Nothing was changed."), "{}", said(&o));
    assert!(stdout(&o).contains("the PATH of your account"), "{}", said(&o));
    assert!(exe.exists() && home.exists());

    let o = smurg(&["uninstall", "--yes", "--json"]);
    assert!(o.status.success(), "{}", said(&o));
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["state"], "removed", "{report}");
    assert_eq!(report["command_state"], "removing", "{report}");
    assert!(!home.exists());
    assert!(!exe.exists());
    // The file that was set aside is deleted once the command has ended.
    let until = Instant::now() + Duration::from_secs(60);
    while !names(&dir).is_empty() {
        assert!(Instant::now() < until, "still there: {:?}", names(&dir));
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Inside a script of a person's own, the installer ends without ending that script: after an
/// install and after a failure, which the script can catch.
#[test]
fn the_installer_does_not_end_a_script_that_runs_it() {
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("bin");
    let own = tmp.path().join("setup.ps1");
    std::fs::write(
        &own,
        "$ErrorActionPreference = 'Stop'\r\n\
         try { Get-Content -Raw -LiteralPath $env:T_SCRIPT | Invoke-Expression }\r\n\
         catch { Write-Output ('caught: ' + $_.Exception.Message) }\r\n\
         Write-Output 'after the installer'\r\n",
    )
    .unwrap();
    let run = || {
        let mut c = powershell();
        c.args(["-ExecutionPolicy", "Bypass", "-File"]).arg(&own);
        let mut c = clean(c, &releases);
        c.env("SMURG_INSTALL_DIR", &dir).env("T_SCRIPT", script());
        c.output().unwrap()
    };

    let o = run();
    assert!(o.status.success(), "{}", said(&o));
    let text = stdout(&o);
    assert!(text.contains("Installed: "), "{text}");
    assert!(text.contains("after the installer"), "{text}");
    assert!(!text.contains("caught: "), "{text}");

    let name = format!("smurg-{BUILT}-{TARGET}.zip");
    releases.put(
        BUILT,
        "SHA256SUMS",
        format!("{}  {name}\n", "1".repeat(64)).into_bytes(),
    );
    let o = run();
    assert!(o.status.success(), "{}", said(&o));
    let text = stdout(&o);
    assert!(text.contains("caught: smurg install: the checksum of"), "{text}");
    assert!(text.contains("after the installer"), "{text}");
}

/// The PATH of the account in the registry: its kind and its text, or `none`.
fn account_path() -> String {
    ps(
        "$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment'); \
         if (@($k.GetValueNames()) -contains 'Path') { \
           $k.GetValueKind('Path').ToString() + '|' + \
           $k.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) \
         } else { 'none' }",
        &[],
    )
}

/// Sets the PATH of the account in the registry to what [`account_path`] gave.
fn set_account_path(to: &str) {
    let mut c = powershell();
    c.args([
        "-Command",
        "$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment'); \
         if ($env:T_KIND -eq 'none') { $k.DeleteValue('Path', $false) } \
         else { $k.SetValue('Path', $env:T_VALUE, [Microsoft.Win32.RegistryValueKind]$env:T_KIND) }",
    ]);
    match to.split_once('|') {
        Some((kind, value)) => c.env("T_KIND", kind).env("T_VALUE", value),
        None => c.env("T_KIND", "none"),
    };
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", said(&o));
}

/// Puts the PATH of the account back when the test ends, however it ends.
struct PathKept(String);

impl Drop for PathKept {
    fn drop(&mut self) {
        set_account_path(&self.0);
    }
}

/// The installer adds its folder to the PATH of the account: once, after what is there, as the
/// kind of text that is there. It writes to the registry of the account that runs the test, so it
/// runs only on a CI runner (a computer that is thrown away), and puts back what it found.
#[test]
fn the_folder_is_added_to_the_path_of_the_account_once() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return;
    }
    let releases = Releases::start(BUILT);
    releases.publish(BUILT);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("my bin");
    let folder = dir.display().to_string();
    let _kept = PathKept(account_path());

    // After the entries that are there; a name of a variable in them stays a name.
    let before = r"ExpandString|%USERPROFILE%\made-up;C:\made-up\keep";
    set_account_path(before);
    let o = install_with(&releases, &dir, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    let text = stdout(&o);
    assert!(
        text.contains(&format!("Added to the PATH of your account: {folder}")),
        "{text}"
    );
    assert!(!text.contains("is not on your PATH"), "{text}");
    assert_eq!(account_path(), format!("{before};{folder}"));

    // It is there now: nothing is added and nothing is said.
    let o = install_with(&releases, &dir, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    assert!(!stdout(&o).contains("Added to the PATH"), "{}", said(&o));
    assert!(!stdout(&o).contains("is not on your PATH"), "{}", said(&o));
    assert_eq!(account_path(), format!("{before};{folder}"));
    // Written another way, with a separator at its end, it is the same folder.
    set_account_path(&format!(
        r"ExpandString|C:\made-up\keep;{}\;",
        folder.to_uppercase()
    ));
    let o = install_with(&releases, &dir, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(
        account_path(),
        format!(r"ExpandString|C:\made-up\keep;{}\;", folder.to_uppercase())
    );

    // A PATH kept as plain text stays plain text.
    set_account_path(r"String|%TEMP%\made-up");
    let o = install_with(&releases, &dir, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(account_path(), format!(r"String|%TEMP%\made-up;{folder}"));

    // No PATH of the account at all: the folder alone.
    set_account_path("none");
    let o = install_with(&releases, &dir, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(account_path(), format!("ExpandString|{folder}"));

    // `SMURG_NO_PATH`, and a folder whose name a PATH entry cannot hold: the PATH is left as it is.
    set_account_path(before);
    let o = install(&releases, &dir, &[]);
    assert!(o.status.success(), "{}", said(&o));
    assert!(stdout(&o).contains("is not on your PATH"), "{}", said(&o));
    assert_eq!(account_path(), before);
    let odd = tmp.path().join("a;b");
    let o = install_with(&releases, &odd, &[], true);
    assert!(o.status.success(), "{}", said(&o));
    assert!(stdout(&o).contains("is not on your PATH"), "{}", said(&o));
    assert_eq!(account_path(), before);
}
