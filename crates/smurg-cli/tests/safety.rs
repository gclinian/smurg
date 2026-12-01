//! The CLI's own safety rules, without a daemon: people commands refused inside a session (V1),
//! `--body-file` / `--spec-file` limited inside a session (V8), and no panic on a closed output (L1).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

const SMURG: &str = env!("CARGO_BIN_EXE_smurg");
const MARKERS: [&str; 5] = [
    "SMURG_SESSION",
    "SMURG_SESSION_TOKEN",
    "SMURG_SOCKET",
    "CLAUDECODE",
    "CLAUDE_PID",
];

/// `smurg` with a state directory that has an owner token but no daemon, and none of the markers.
fn smurg(home: &Path) -> Command {
    let mut c = Command::new(SMURG);
    c.env("SMURG_HOME", home);
    for k in MARKERS {
        c.env_remove(k);
    }
    c
}

fn home() -> tempfile::TempDir {
    let t = tempfile::Builder::new().prefix("sm").tempdir_in("/tmp").unwrap();
    std::fs::create_dir_all(t.path().join("run")).unwrap();
    std::fs::write(t.path().join("run/owner.token"), "owner-secret\n").unwrap();
    t
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const OWNER_ONLY: &str = "error: owner_only: this command is for the person, not for an agent";

/// V1: with no marker the CLI goes for the daemon (not running here: exit 3); with any marker set,
/// even empty, it refuses before it reads the owner token.
#[test]
fn people_commands_are_refused_inside_a_session() {
    let h = home();
    let o = smurg(h.path()).args(["inbox"]).output().unwrap();
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    for k in MARKERS {
        for v in ["1", ""] {
            if k == "SMURG_SESSION_TOKEN" && v.is_empty() {
                continue;
            }
            let o = smurg(h.path())
                .args(["inbox", "answer", "i_0123456789abcdef", "always"])
                .env(k, v)
                .output()
                .unwrap();
            assert_eq!(o.status.code(), Some(1), "{k}={v:?}: {}", stderr(&o));
            assert_eq!(stderr(&o).trim(), OWNER_ONLY, "{k}={v:?}");
        }
    }
}

/// V1: an agent that unsets the variables is still found through its ancestors (Linux).
#[cfg(target_os = "linux")]
#[test]
fn unset_variables_do_not_leave_the_session() {
    let h = home();
    let mut sh = Command::new("sh");
    sh.env("SMURG_HOME", h.path());
    for k in MARKERS {
        sh.env_remove(k);
    }
    let o = sh
        .env("SMURG_SESSION", "s_0123456789abcdef")
        .args([
            "-c",
            &format!("env -u SMURG_SESSION -u SMURG_SESSION_TOKEN {SMURG} members; exit $?"),
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert_eq!(stderr(&o).trim(), OWNER_ONLY);
}

/// V8: inside a session a body file outside the working directory and the temporary directories is
/// refused before anything is read; one in the working directory is read (and then the missing
/// daemon is the error); a file over the limit is refused by its size.
#[test]
fn body_files_inside_a_session() {
    let h = home();
    let cwd = tempfile::Builder::new().prefix("smw").tempdir_in("/tmp").unwrap();
    let outside = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    std::fs::write(outside.path().join("secret.txt"), "s").unwrap();
    std::fs::write(cwd.path().join("body.txt"), "hello").unwrap();
    std::fs::write(cwd.path().join("big.txt"), vec![b'x'; 300 * 1024]).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), cwd.path().join("link.txt")).unwrap();
    let send = |file: &Path| {
        smurg(h.path())
            .current_dir(cwd.path())
            .env("SMURG_SESSION", "s_0123456789abcdef")
            .env("SMURG_SESSION_TOKEN", "tok")
            .env("SMURG_SOCKET", h.path().join("run/none.sock"))
            // Only the working directory: no temporary directory that holds the outside file.
            .env("TMPDIR", cwd.path())
            .env_remove("CLAUDE_CODE_TMPDIR")
            .args(["send", "--to", "box/agent", "--body-file"])
            .arg(file)
            .output()
            .unwrap()
    };
    for f in [outside.path().join("secret.txt"), cwd.path().join("link.txt")] {
        let o = send(&f);
        assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
        assert!(
            stderr(&o).starts_with("error: forbidden: inside a session"),
            "{}",
            stderr(&o)
        );
    }
    let o = send(&cwd.path().join("big.txt"));
    assert!(stderr(&o).starts_with("error: too_large:"), "{}", stderr(&o));
    let o = send(Path::new("body.txt"));
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    // Outside a session the path rule does not apply (the size limit does).
    let o = smurg(h.path())
        .args(["send", "--to", "box/agent", "--body-file"])
        .arg(outside.path().join("secret.txt"))
        .output()
        .unwrap();
    assert!(
        stderr(&o).contains("runs inside a session smurg started"),
        "{}",
        stderr(&o)
    );
}

/// L1: a closed output ends the program quietly (exit 0), never with a panic (exit 101).
#[test]
fn closed_output_is_not_a_panic() {
    let h = home();
    for args in [
        vec!["version"],
        vec!["skills", "get", "smurg"],
        vec!["skills", "list"],
        vec!["--json", "version"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let o = smurg(h.path())
            .args(&args)
            .stdout(Stdio::from(writer))
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", stderr(&o));
        assert!(!stderr(&o).contains("panicked"), "{args:?}: {}", stderr(&o));
    }
    // A full disk: an error line and exit 1, no panic.
    if Path::new("/dev/full").exists() {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let o = smurg(h.path())
            .args(["skills", "get", "smurg"])
            .stdout(Stdio::from(full))
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
        assert!(
            stderr(&o).starts_with("error: internal: cannot write the output"),
            "{}",
            stderr(&o)
        );
    }
}
