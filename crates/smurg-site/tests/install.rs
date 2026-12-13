//! `scripts/install.sh`, the installer that `curl -fsSL https://smurg.ai/install.sh | sh` runs,
//! against a release served from this computer: a small HTTP server with the addresses of GitHub's
//! releases, and archives whose `smurg` is a shell script.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const NEWEST: &str = "9.9.9";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.sh")
}

/// The target this computer installs, as the installer names it.
fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    format!("{os}-{arch}")
}

fn sha256(file: &Path) -> String {
    for (tool, args) in [("sha256sum", vec![]), ("shasum", vec!["-a", "256"])] {
        if let Ok(o) = Command::new(tool).args(&args).arg(file).output()
            && o.status.success()
        {
            let text = String::from_utf8_lossy(&o.stdout).into_owned();
            return text.split_whitespace().next().unwrap().to_owned();
        }
    }
    panic!("no sha256sum and no shasum on this computer");
}

/// A `smurg` that answers `version` with `says` and `status` with 0 only while the file
/// `daemon-runs` lies beside it.
fn fake_smurg(says: &str) -> String {
    format!(
        "#!/bin/sh\ncase \"$1\" in\n  version) echo 'smurg {says} (protocol 1)' ;;\n  status) [ -e \"$(dirname \"$0\")/daemon-runs\" ] ;;\nesac\n"
    )
}

/// The bytes of `smurg-<version>-<target>.tar.gz` holding `program` as its `smurg`.
fn archive(version: &str, program: &str) -> Vec<u8> {
    let tmp = tempfile::tempdir().unwrap();
    let name = format!("smurg-{version}-{}", target());
    let dir = tmp.path().join(&name);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("smurg"), program).unwrap();
    std::fs::set_permissions(dir.join("smurg"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("LICENSE"), "MIT").unwrap();
    let file = tmp.path().join("a.tar.gz");
    let o = Command::new("tar")
        .arg("-C")
        .arg(tmp.path())
        .arg("-czf")
        .arg(&file)
        .arg(&name)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    std::fs::read(file).unwrap()
}

/// The releases, served on 127.0.0.1 the way GitHub serves them: `latest` redirects to the newest
/// tag, `download/v<version>/<file>` is a file.
struct Releases {
    port: u16,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Releases {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (f, a) = (files.clone(), asked.clone());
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
                a.lock().unwrap().push(format!("{method} {path}"));
                let head = method == "HEAD";
                let answer: Vec<u8> = if path == "/releases/latest" {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: /releases/tag/v{NEWEST}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes()
                } else if path.starts_with("/releases/tag/") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else if let Some(body) = f.lock().unwrap().get(path) {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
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
        Self { port, files, asked }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/releases", self.port)
    }

    /// Publishes `version` with an archive holding `program`, and a `SHA256SUMS` that lists it.
    fn publish(&self, version: &str, program: &str) {
        let name = format!("smurg-{version}-{}.tar.gz", target());
        let bytes = archive(version, program);
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(&name), &bytes).unwrap();
        let sums = format!("{}  {name}\n", sha256(&tmp.path().join(&name)));
        self.put(version, &name, bytes);
        self.put(version, "SHA256SUMS", sums.into_bytes());
    }

    fn put(&self, version: &str, name: &str, bytes: Vec<u8>) {
        self.files
            .lock()
            .unwrap()
            .insert(format!("/releases/download/v{version}/{name}"), bytes);
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// One run of the installer, piped into `sh` as `curl ... | sh` does, with only these variables.
struct Run<'a> {
    releases: &'a Releases,
    home: &'a Path,
    vars: Vec<(&'a str, String)>,
    path_first: Option<&'a Path>,
    text: Option<String>,
}

impl<'a> Run<'a> {
    fn new(releases: &'a Releases, home: &'a Path) -> Self {
        Self {
            releases,
            home,
            vars: Vec::new(),
            path_first: None,
            text: None,
        }
    }

    fn var(mut self, name: &'a str, value: &str) -> Self {
        self.vars.push((name, value.to_owned()));
        self
    }

    fn go(self) -> Output {
        let text = self
            .text
            .unwrap_or_else(|| std::fs::read_to_string(script()).unwrap());
        let mut path = std::env::var("PATH").unwrap();
        if let Some(first) = self.path_first {
            path = format!("{}:{path}", first.display());
        }
        let mut sh = Command::new("sh");
        sh.env_clear()
            .env("PATH", path)
            .env("HOME", self.home)
            .env("SHELL", "/bin/zsh")
            .env("SMURG_RELEASES", self.releases.address())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in &self.vars {
            sh.env(name, value);
        }
        let mut child = sh.spawn().unwrap();
        // A script that stops early may close its input before all of it is written.
        let _ = child.stdin.take().unwrap().write_all(text.as_bytes());
        child.wait_with_output().unwrap()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The run failed with `words` in its one line, and installed nothing in `home`.
fn refused(o: &Output, home: &Path, words: &str) {
    assert_eq!(o.status.code(), Some(1), "{}{}", out(o), err(o));
    assert!(err(o).contains(words), "{}", err(o));
    assert!(!home.join(".local/bin/smurg").exists(), "something was installed");
}

#[test]
fn the_newest_release_is_installed_and_then_replaced() {
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    releases.publish("9.9.8", &fake_smurg("9.9.8"));
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");

    let o = Run::new(&releases, home.path()).go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let installed = bin.join("smurg");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), fake_smurg(NEWEST));
    assert_eq!(
        std::fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let said = out(&o);
    assert!(
        said.contains(&format!(
            "Installed: {} (smurg {NEWEST} (protocol 1))",
            installed.display()
        )),
        "{said}"
    );
    // The folder is not on the PATH of this run: the line to add it names the profile of the shell.
    assert!(
        said.contains(&format!(
            "echo 'export PATH=\"{}:$PATH\"' >> {}/.zshrc",
            bin.display(),
            home.path().display()
        )),
        "{said}"
    );
    assert!(!said.contains("daemon is running"), "{said}");
    assert_eq!(
        releases.asked(),
        [
            "HEAD /releases/latest".to_owned(),
            format!("HEAD /releases/tag/v{NEWEST}"),
            format!(
                "GET /releases/download/v{NEWEST}/smurg-{NEWEST}-{}.tar.gz",
                target()
            ),
            format!("GET /releases/download/v{NEWEST}/SHA256SUMS"),
        ]
    );

    // A named version (with or without the v) asks for no "latest"; a daemon that runs is told about;
    // a folder on the PATH needs no line; nothing is left beside the program.
    std::fs::write(bin.join("daemon-runs"), "").unwrap();
    let before = releases.asked().len();
    let o = Run::new(&releases, home.path())
        .var("SMURG_VERSION", "v9.9.8")
        .var("SMURG_INSTALL_DIR", bin.to_str().unwrap())
        .var(
            "PATH",
            &format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), fake_smurg("9.9.8"));
    let said = out(&o);
    // Outside Claude Code the person is told how to restart the daemon, word for word.
    assert!(
        said.contains(
            "A smurg daemon is running. It stays the version it was started as. To use this one, stop it\n\
             (smurg stop: its sessions end) and start it again.\n"
        ),
        "{said}"
    );
    assert!(!said.contains("is not on your PATH"), "{said}");
    assert!(
        releases.asked()[before..]
            .iter()
            .all(|r| r.contains("/download/v9.9.8/")),
        "{:?}",
        releases.asked()
    );
    let mut left: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["daemon-runs", "smurg"]);
}

#[test]
fn a_file_that_is_not_the_released_one_is_not_installed() {
    let home = tempfile::tempdir().unwrap();
    let name = format!("smurg-{NEWEST}-{}.tar.gz", target());

    // Another sum than the listed one.
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    releases.put(
        NEWEST,
        &name,
        archive(NEWEST, &fake_smurg(NEWEST).replace("protocol 1", "protocol 2")),
    );
    refused(
        &Run::new(&releases, home.path()).go(),
        home.path(),
        "but SHA256SUMS lists",
    );

    // Not listed at all.
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    releases.put(NEWEST, "SHA256SUMS", b"0000  another-file.tar.gz\n".to_vec());
    refused(
        &Run::new(&releases, home.path()).go(),
        home.path(),
        "does not list",
    );

    // The right sum, but the program is another version.
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg("9.9.7"));
    refused(
        &Run::new(&releases, home.path()).go(),
        home.path(),
        &format!("says \"smurg 9.9.7 (protocol 1)\", not smurg {NEWEST}"),
    );

    // The right sum, but the program does not run on this computer.
    let releases = Releases::start();
    releases.publish(NEWEST, "#!/nonexistent/interpreter\n");
    refused(
        &Run::new(&releases, home.path()).go(),
        home.path(),
        "does not run on this computer",
    );

    // No such release.
    let releases = Releases::start();
    refused(
        &Run::new(&releases, home.path()).go(),
        home.path(),
        "could not be downloaded",
    );
}

#[test]
fn what_cannot_be_installed_is_said_before_anything_is_downloaded() {
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    let home = tempfile::tempdir().unwrap();
    let run = || Run::new(&releases, home.path());

    refused(
        &run().var("SMURG_VERSION", "9.9").go(),
        home.path(),
        "SMURG_VERSION must be like",
    );
    refused(
        &run().var("SMURG_VERSION", "9.9.9; id").go(),
        home.path(),
        "SMURG_VERSION must be like",
    );
    refused(
        &run().var("SMURG_VERSION", "0.7.0").go(),
        home.path(),
        "0.8.0 and later, not 0.7.0",
    );
    refused(
        &run().var("SMURG_INSTALL_DIR", "bin").go(),
        home.path(),
        "must be a full path",
    );

    // Another system, another processor: a `uname` that says so, first on the PATH.
    for (system, machine, words) in [
        (
            "MINGW64_NT-10.0",
            "x86_64",
            "On Windows, run in PowerShell: irm https://smurg.ai/install.ps1 | iex",
        ),
        ("Linux", "riscv64", "no smurg for this processor (riscv64)"),
    ] {
        let fake = tempfile::tempdir().unwrap();
        let uname = fake.path().join("uname");
        std::fs::write(
            &uname,
            format!("#!/bin/sh\ncase \"$1\" in -s) echo '{system}' ;; -m) echo '{machine}' ;; esac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&uname, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut r = run();
        r.path_first = Some(fake.path());
        refused(&r.go(), home.path(), words);
    }
    assert!(releases.asked().is_empty(), "{:?}", releases.asked());
}

/// `curl ... | sh` may deliver only the beginning of the file. Whatever line it stops after, nothing
/// is asked of the network and nothing is installed.
#[test]
fn a_copy_cut_short_does_nothing() {
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    let home = tempfile::tempdir().unwrap();
    let whole = std::fs::read_to_string(script()).unwrap();
    let lines: Vec<&str> = whole.lines().collect();
    assert_eq!(lines.last(), Some(&"main \"$@\""));
    for keep in (1..lines.len()).step_by(7).chain([lines.len() - 1]) {
        let mut r = Run::new(&releases, home.path());
        r.text = Some(format!("{}\n", lines[..keep].join("\n")));
        let o = r.go();
        assert!(out(&o).is_empty(), "after {keep} lines: {}", out(&o));
        assert!(!home.path().join(".local").exists(), "after {keep} lines");
    }
    assert!(releases.asked().is_empty(), "{:?}", releases.asked());
}

/// For a Claude Code that runs the install line, the notes on a running daemon and on a folder off
/// the PATH leave the restart and the shell profile to its user.
#[test]
fn a_claude_code_is_told_to_leave_the_daemon_and_profile_to_its_user() {
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");

    let o = Run::new(&releases, home.path()).go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    std::fs::write(bin.join("daemon-runs"), "").unwrap();
    let o = Run::new(&releases, home.path()).var("CLAUDECODE", "1").go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let said = out(&o);
    assert!(
        said.contains(
            "A smurg daemon is running. It stays the version it was started as. Ask your user before\n\
             restarting it: smurg setup says how."
        ),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "{d} is not on PATH here: use the full path {d}/smurg. Your user can add it to PATH in\n\
             their shell's profile.",
            d = bin.display()
        )),
        "{said}"
    );
    assert!(!said.contains("smurg stop"), "{said}");
    assert!(!said.contains(">> "), "{said}");
    assert!(!said.contains("open a new terminal"), "{said}");
}

/// The installer's last lines name `smurg setup`: for a person, the command with its full path and a
/// word on Claude Code; for a Claude Code that runs the install line, what to do next and where its
/// guide is.
#[test]
fn the_closing_lines_name_setup() {
    let releases = Releases::start();
    releases.publish(NEWEST, &fake_smurg(NEWEST));
    let home = tempfile::tempdir().unwrap();
    let smurg = home.path().join(".local/bin/smurg");

    let o = Run::new(&releases, home.path()).go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let said = out(&o);
    assert!(
        said.contains(&format!("Next: {} setup", smurg.display())),
        "{said}"
    );
    assert!(said.contains("paste the install line into Claude Code"), "{said}");
    assert!(!said.contains("Next (for Claude Code)"), "{said}");
    assert!(!said.contains("smurg daemon "), "{said}");

    let o = Run::new(&releases, home.path()).var("CLAUDECODE", "1").go();
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let said = out(&o);
    assert!(
        said.contains(&format!(
            "Next (for Claude Code): run {} setup and do what its Next line says;",
            smurg.display()
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "{} skills get smurg --reference references/setup.md",
            smurg.display()
        )),
        "{said}"
    );
}
