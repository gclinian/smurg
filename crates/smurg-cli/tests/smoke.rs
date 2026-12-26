//! One run of the real `smurg` executable from start to stop, with nothing that only one system has:
//! a daemon in the background, a workspace, two agents that register and write to each other, and the
//! stop. It runs on every system the workspace is built for; on Windows it is the test that the local
//! connection there (a port on `127.0.0.1` behind a key) carries the whole exchange.
//!
//! The two agents are stand-ins: a process that only waits (its id is what a Claude Code would give
//! its commands as `CLAUDE_PID`) and the `smurg` commands a Claude Code would run for it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");

/// How long one command may run, and how long its output may stay open after it ended.
const COMMAND_LIMIT: Duration = Duration::from_secs(90);
const OUTPUT_LIMIT: Duration = Duration::from_secs(15);

/// Everything `from` gives until it ends, read on a thread of its own.
fn all_of(mut from: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut got = Vec::new();
        let _ = from.read_to_end(&mut got);
        let _ = tx.send(got);
    });
    rx
}

/// Runs `command` to its end and gives what it wrote, as `Command::output` does, but never waits
/// without end: a command that does not end fails the test, and so does output that stays open after
/// the command ended. The second is a process the command left behind (the daemon in the background)
/// that holds the caller's pipe; whoever reads a `smurg` command's output (an agent's tool, a script)
/// would then wait for as long as the daemon runs.
fn finish(mut command: Command, what: &str) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = all_of(child.stdout.take().unwrap());
    let err = all_of(child.stderr.take().unwrap());
    let until = Instant::now() + COMMAND_LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`smurg {what}` did not end in {} s", COMMAND_LIMIT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let open = |stream: &str| -> Vec<u8> {
        panic!(
            "`smurg {what}` ended ({status}) but its {stream} stayed open for {} s: a process it left behind holds it",
            OUTPUT_LIMIT.as_secs()
        )
    };
    Output {
        status,
        stdout: out.recv_timeout(OUTPUT_LIMIT).unwrap_or_else(|_| open("output")),
        stderr: err
            .recv_timeout(OUTPUT_LIMIT)
            .unwrap_or_else(|_| open("error output")),
    }
}

/// A process that only waits, for ten minutes at most.
fn sleeper() -> Sleeper {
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
    Sleeper(
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// Ended when the test ends, however it ends.
struct Sleeper(std::process::Child);

impl Sleeper {
    fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
        finish(self.smurg(args), &args.join(" "))
    }

    /// A `smurg` command as the tool of the agent whose process is `pid` runs it.
    fn agent(&self, pid: u32, args: &[&str]) -> Output {
        let mut c = self.smurg(args);
        c.env("CLAUDECODE", "1").env("CLAUDE_PID", pid.to_string());
        finish(c, &args.join(" "))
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

    let alpha = sleeper();
    let beta = sleeper();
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

    // A session that smurg starts, in a terminal of its own (on Windows a ConPTY). Its agent, the
    // stand-in, runs the command of its first prompt with the session's own environment.
    let first = root.join("first-prompt.txt");
    std::fs::write(
        &first,
        format!("run: smurg send --to {alpha_is} --body 'from a session smurg started'"),
    )
    .unwrap();
    ok(run.person(&[
        "session",
        "start",
        "--name",
        "worker",
        "--prompt-file",
        first.to_str().unwrap(),
    ]));
    let worker_is = format!("{}/worker", alpha_is.rsplit_once('/').unwrap().0);
    let mail_of_alpha = |want: &str| {
        let until = Instant::now() + Duration::from_secs(60);
        let mut seen = String::new();
        while !seen.contains(want) {
            assert!(
                Instant::now() < until,
                "no mail with {want:?} for alpha; its mail so far: {seen:?}; the sessions: {}",
                text(&run.person(&["session", "list"]))
            );
            std::thread::sleep(Duration::from_millis(300));
            seen.push_str(&text(&run.agent(alpha.id(), &["check"])));
        }
    };
    mail_of_alpha("from a session smurg started");
    // Mail wakes it: smurg types a note into its terminal, the stand-in reads the mail and answers.
    ok(run.agent(
        alpha.id(),
        &[
            "send",
            "--to",
            &worker_is,
            "--kind",
            "question",
            "--subject",
            "are you awake",
            "--body",
            "reply: woken by what smurg typed",
        ],
    ));
    mail_of_alpha("woken by what smurg typed");
    // Closed, it is no live session any more.
    ok(run.person(&["session", "close", "worker"]));
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let agents = ok(run.agent(alpha.id(), &["agents"]));
        if !agents.contains("worker") {
            break;
        }
        assert!(Instant::now() < until, "worker is still an agent: {agents}");
        std::thread::sleep(Duration::from_millis(300));
    }

    ok(run.person(&["stop"]));
    let o = run.person(&["status"]);
    assert!(!o.status.success(), "{}", text(&o));
    assert!(!socket(&run.home).exists());
}

/// `rm -rf ~/.smurg` while the daemon runs, then smurg set up again: the lock went with the folder, so a
/// second daemon starts there with another key. The first one must end by itself (it would stay in the
/// account as a second computer of the same name, on its old version, that nothing here can stop), and must
/// leave the second one's socket and files alone, also when a signal ends it first.
#[cfg(unix)]
#[test]
fn a_daemon_whose_state_folder_was_deleted_gives_way_to_the_next_one() {
    for signal in [false, true] {
        let tmp = tempfile::Builder::new().prefix("sk").tempdir_in("/tmp").unwrap();
        let root = smurg_daemon::os::canonicalize(tmp.path()).unwrap();
        let run = Run {
            home: root.join("h"),
            proj: root.join("proj"),
        };
        std::fs::create_dir_all(&run.proj).unwrap();
        let status =
            || -> serde_json::Value { serde_json::from_str(&ok(run.person(&["status", "--json"]))).unwrap() };
        let runs = |pid: &str| {
            Command::new("ps")
                .args(["-p", pid, "-o", "stat="])
                .output()
                .is_ok_and(|o| {
                    let stat = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    !stat.is_empty() && !stat.starts_with('Z')
                })
        };

        ok(run.person(&["daemon", "--background"]));
        let first = status();
        let old = first["pid"].to_string();
        std::fs::remove_dir_all(&run.home).unwrap();
        ok(run.person(&["daemon", "--background"]));
        let _stop = Stop(&run);
        let second = status();
        assert_ne!(first["machine_id"], second["machine_id"]);
        assert!(runs(&old) || !signal, "the first one still runs beside it");
        if signal {
            ok(finish(
                {
                    let mut c = Command::new("kill");
                    c.args(["-TERM", &old]);
                    c
                },
                "kill",
            ));
        }
        let until = Instant::now() + Duration::from_secs(30);
        while runs(&old) {
            assert!(Instant::now() < until, "the first daemon still runs ({signal})");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(status(), second, "the second one is found and unchanged");
        ok(run.person(&["stop"]));
        assert!(!socket(&run.home).exists());
    }
}
