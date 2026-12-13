//! One run of the real `smurg` executable from start to stop, with nothing that only one system has:
//! a daemon in the background, a workspace, two agents that register and write to each other, and the
//! stop. It runs on every system the workspace is built for; on Windows it is the test that the local
//! connection there (a port on `127.0.0.1` behind a key) carries the whole exchange.
//!
//! The two agents are stand-ins: a process that only waits (its id is what a Claude Code would give
//! its commands as `CLAUDE_PID`) and the `smurg` commands a Claude Code would run for it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");

/// A process that only waits, for ten minutes at most.
fn sleeper() -> std::process::Child {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 600",
        ]);
        c
    } else {
        let mut c = Command::new("sleep");
        c.arg("600");
        c
    };
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

struct Run {
    home: PathBuf,
    proj: PathBuf,
}

impl Run {
    /// A `smurg` command of the person: no session, no agent.
    fn smurg(&self, args: &[&str]) -> Command {
        let mut c = Command::new(SMURG);
        for k in smurg_daemon::config::CHILD_ENV {
            c.env_remove(k);
        }
        for (k, v) in std::env::vars_os() {
            if let (Some(k), Some(v)) = (k.to_str(), v.to_str())
                && smurg_daemon::config::is_child_env(k, v)
            {
                c.env_remove(k);
            }
        }
        c.args(args)
            .current_dir(&self.proj)
            .env("SMURG_HOME", &self.home)
            .env("SMURG_CLAUDE_BIN", FAKE)
            .env("SMURG_CODEX_BIN", "smurg-test-no-such-codex")
            .env("SMURG_AGY_BIN", "smurg-test-no-such-agy")
            .stdin(Stdio::null());
        c
    }

    fn person(&self, args: &[&str]) -> Output {
        self.smurg(args).output().unwrap()
    }

    /// A `smurg` command as the tool of the agent whose process is `pid` runs it.
    fn agent(&self, pid: u32, args: &[&str]) -> Output {
        self.smurg(args)
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PID", pid.to_string())
            .output()
            .unwrap()
    }
}

fn text(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", text(&o));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The daemon of `run` is stopped when the test ends, however it ends.
struct Stop<'a>(&'a Run);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        let _ = self.0.person(&["stop"]);
    }
}

/// The address `<machine>/<name>` in what `smurg session register` said.
fn address(said: &str, name: &str) -> String {
    let end = format!("/{name}");
    said.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || "._-/".contains(c))))
        .find(|w| w.ends_with(&end) && w.len() > end.len())
        .unwrap_or_else(|| panic!("no address of {name} in: {said}"))
        .to_string()
}

fn socket(home: &Path) -> PathBuf {
    smurg_daemon::StatePaths::new(home).socket()
}

#[test]
fn a_daemon_two_agents_and_their_mail_from_start_to_stop() {
    // A short path: a Unix socket's path is limited to about 100 bytes.
    let tmp = if cfg!(unix) {
        tempfile::Builder::new().prefix("sk").tempdir_in("/tmp").unwrap()
    } else {
        tempfile::Builder::new().prefix("sk").tempdir().unwrap()
    };
    let root = smurg_daemon::os::canonicalize(tmp.path()).unwrap();
    let run = Run {
        home: root.join("h"),
        proj: root.join("proj"),
    };
    std::fs::create_dir_all(&run.proj).unwrap();

    // Nothing runs yet.
    let o = run.person(&["status"]);
    assert!(!o.status.success(), "{}", text(&o));

    ok(run.person(&["daemon", "--background"]));
    let _stop = Stop(&run);
    assert!(socket(&run.home).exists());
    let status: serde_json::Value = serde_json::from_str(&ok(run.person(&["status", "--json"]))).unwrap();
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"), "{status}");
    // A second start finds the first.
    ok(run.person(&["daemon", "--background"]));

    ok(run.person(&["workspace", "create", run.proj.to_str().unwrap()]));

    let mut alpha = sleeper();
    let mut beta = sleeper();
    let alpha_is = address(
        &ok(run.agent(alpha.id(), &["session", "register", "--name", "alpha"])),
        "alpha",
    );
    let beta_is = address(
        &ok(run.agent(beta.id(), &["session", "register", "--name", "beta"])),
        "beta",
    );

    // Each sees the other, and a letter goes from one to the other and back.
    let agents = ok(run.agent(alpha.id(), &["agents"]));
    assert!(agents.contains("beta"), "{agents}");
    ok(run.agent(
        alpha.id(),
        &["send", "--to", &beta_is, "--body", "a letter from alpha"],
    ));
    let got = ok(run.agent(beta.id(), &["check"]));
    assert!(got.contains("a letter from alpha"), "{got}");
    ok(run.agent(
        beta.id(),
        &["send", "--to", &alpha_is, "--body", "an answer from beta"],
    ));
    let got = ok(run.agent(alpha.id(), &["check"]));
    assert!(got.contains("an answer from beta"), "{got}");

    // The person's own view names both.
    let sessions = ok(run.person(&["session", "list"]));
    assert!(
        sessions.contains("alpha") && sessions.contains("beta"),
        "{sessions}"
    );

    ok(run.person(&["stop"]));
    let o = run.person(&["status"]);
    assert!(!o.status.success(), "{}", text(&o));
    assert!(!socket(&run.home).exists());

    for c in [&mut alpha, &mut beta] {
        let _ = c.kill();
        let _ = c.wait();
    }
}
