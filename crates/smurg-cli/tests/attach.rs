//! `smurg attach` in a real pseudo terminal against a real daemon (in this process): the terminal is
//! given back on detach and on SIGTERM (L2), and a session of this machine cannot set the clipboard
//! (OSC 52) unless `--allow-clipboard`.

// These tests type into terminals, start shell scripts as stand-in programs and signal processes: they
// run on Unix. What runs on every system is in `smoke.rs`.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use smurg_daemon::{Config, Daemon, Timings};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const FAKE: &str = env!("CARGO_BIN_EXE_smurg-test-claude");

fn cli(home: &Path, args: &[&str]) -> std::process::Output {
    let mut c = std::process::Command::new(SMURG);
    c.args(args).env("SMURG_HOME", home);
    for k in smurg_daemon::config::CHILD_ENV {
        c.env_remove(k);
    }
    c.output().unwrap()
}

struct Attached {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    rx: mpsc::Receiver<Vec<u8>>,
    seen: Vec<u8>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

impl Attached {
    fn start(home: &Path, args: &[&str]) -> Attached {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(SMURG);
        cmd.arg("attach");
        cmd.args(args);
        cmd.env("SMURG_HOME", home);
        for k in smurg_daemon::config::CHILD_ENV {
            cmd.env_remove(k);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = pty.master.take_writer().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n) = reader.read(&mut b) {
                if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Attached {
            child,
            writer,
            rx,
            seen: Vec::new(),
            _master: pty.master,
        }
    }

    fn wait_for(&mut self, needle: &[u8]) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.seen.windows(needle.len()).any(|w| w == needle) {
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(b) => self.seen.extend(b),
                Err(_) => panic!(
                    "no {:?} in {:?}",
                    String::from_utf8_lossy(needle),
                    String::from_utf8_lossy(&self.seen)
                ),
            }
        }
    }

    fn exit_code(&mut self) -> u32 {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                // Collect what is left of the output.
                while let Ok(b) = self.rx.recv_timeout(Duration::from_millis(300)) {
                    self.seen.extend(b);
                }
                return st.exit_code();
            }
            assert!(Instant::now() < end, "attach did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_gives_the_terminal_back_and_keeps_the_clipboard() {
    let tmp = tempfile::Builder::new().prefix("sm").tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("h");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let mut cfg = Config::new(&home, SMURG);
    cfg.claude_bin = FAKE.to_string();
    // Never a real Codex or Antigravity: a test that needs one sets a stand-in.
    cfg.codex_bin = "smurg-test-no-such-codex".to_string();
    cfg.agy_bin = "smurg-test-no-such-agy".to_string();
    cfg.machine_name = Some("attachbox".into());
    cfg.skill_stub = include_str!("../skill/SKILL.md").to_string();
    cfg.timings = Timings::default();
    let handle = Daemon::start(cfg).await.unwrap();
    let h2 = home.clone();
    let proj2 = proj.clone();
    tokio::task::spawn_blocking(move || {
        let home = h2;
        let o = cli(&home, &["workspace", "create", proj2.to_str().unwrap()]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let o = cli(&home, &["session", "start", "--kind", "shell", "--name", "sh1"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

        // 1. Detach with Ctrl-]: the clipboard sequence did not pass, the reset was written.
        let mut a = Attached::start(&home, &["sh1"]);
        a.wait_for(b"\x1b[2J\x1b[H");
        a.writer
            .write_all(b"printf '\\033]52;c;ZXZpbA==\\007CLIP%s\\n' DONE\r")
            .unwrap();
        a.wait_for(b"CLIPDONE");
        a.writer.write_all(&[0x1d]).unwrap();
        assert_eq!(a.exit_code(), 0);
        assert!(
            !contains(&a.seen, b"\x1b]52;"),
            "{:?}",
            String::from_utf8_lossy(&a.seen)
        );
        for reset in [
            &b"\x1b[?2004l"[..],
            b"\x1b[?1000l",
            b"\x1b[?25h",
            b"\x1b[?1049l",
            b"\x1b[r",
        ] {
            assert!(contains(&a.seen, reset), "no {reset:?} after detach");
        }
        assert!(contains(&a.seen, b"[detached from"));

        // 2. With --allow-clipboard the sequence passes.
        let mut a = Attached::start(&home, &["sh1", "--allow-clipboard"]);
        a.wait_for(b"\x1b[2J\x1b[H");
        a.writer
            .write_all(b"printf '\\033]52;c;b2s=\\007OK%s\\n' TWO\r")
            .unwrap();
        a.wait_for(b"OKTWO");
        assert!(contains(&a.seen, b"\x1b]52;c;b2s=\x07"));

        // 3. SIGTERM: the terminal is given back and the exit code says why.
        let pid = a.child.process_id().unwrap();
        let before = a.seen.len();
        rustix::process::kill_process(
            rustix::process::Pid::from_raw(pid as i32).unwrap(),
            rustix::process::Signal::TERM,
        )
        .unwrap();
        assert_eq!(a.exit_code(), 143);
        let after = &a.seen[before..];
        assert!(
            contains(after, b"\x1b[?2004l") && contains(after, b"\x1b[?25h"),
            "{after:?}"
        );
    })
    .await
    .unwrap();
    handle.daemon().stop();
    handle.wait().await;
}
