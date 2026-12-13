//! Windows' own ways to name or reach a file: alternate data streams, device names, short 8.3 names,
//! junctions and symbolic links. Every test works in its own temporary folder.
//!
//! Junctions need no privilege (`mklink /J`). A symbolic link does (or Developer Mode): a test that
//! needs one prints a note and returns when it cannot make it. A volume without 8.3 names skips the
//! short-name checks the same way.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure
use smurg_files::{Access, FileTree, IgnoreOptions, Roots};
use smurg_proto::ErrorCode;
use smurg_proto::types::{FileRef, Role};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

const OWNER: Role = Role::Agent;

struct Env {
    _t: tempfile::TempDir,
    root: PathBuf,
    out: PathBuf,
    tree: FileTree,
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ws");
    let out = t.path().join("outside");
    for d in ["src", ".git", ".ssh", ".claude"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::create_dir_all(&out).unwrap();
    for (p, c) in [
        ("src/main.rs", "fn main() {}\n"),
        (".git/config", "[core]\n"),
        (".env", "TOKEN=1\n"),
        (".ssh/id_ed25519", "KEY\n"),
        (".ssh/config", "Host example\n"),
        ("CLAUDE.md", "be nice\n"),
        (".claude/settings.json", "{}\n"),
    ] {
        std::fs::write(root.join(p), c).unwrap();
    }
    std::fs::write(out.join("secret.txt"), b"OUTSIDE").unwrap();
    let tree = FileTree::new(Roots::new(&root).unwrap(), IgnoreOptions { global: false });
    Env {
        _t: t,
        root,
        out,
        tree,
    }
}

fn f(p: &str) -> FileRef {
    FileRef {
        worktree: None,
        path: p.into(),
    }
}

fn refused(code: ErrorCode) -> bool {
    matches!(code, ErrorCode::Forbidden | ErrorCode::BadRequest)
}

fn outside_intact(e: &Env) {
    assert_eq!(std::fs::read(e.out.join("secret.txt")).unwrap(), b"OUTSIDE");
    assert_eq!(
        std::fs::read_dir(&e.out).unwrap().count(),
        1,
        "nothing created outside"
    );
}

/// Makes a junction at `link` to the folder `target` (no privilege needed). False when it failed.
fn junction(target: &Path, link: &Path) -> bool {
    let made = std::process::Command::new("cmd")
        .raw_arg(format!(
            "/C mklink /J \"{}\" \"{}\"",
            link.display(),
            target.display()
        ))
        .output();
    match made {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            eprintln!(
                "note: mklink /J failed: {}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            false
        }
        Err(err) => {
            eprintln!("note: cmd did not run: {err}");
            false
        }
    }
}

/// The short 8.3 name of an existing entry, when the volume made one that differs from its name.
fn short_name(path: &Path) -> Option<String> {
    let o = std::process::Command::new("cmd")
        .raw_arg(format!("/C for %I in (\"{}\") do @echo %~snxI", path.display()))
        .output()
        .ok()?;
    let short = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let long = path.file_name()?.to_string_lossy().to_string();
    (o.status.success() && !short.is_empty() && !short.eq_ignore_ascii_case(&long)).then_some(short)
}

#[tokio::test]
async fn stream_device_and_windows_only_names_are_refused() {
    let e = env();
    for p in [
        ".env:x",
        ".env::$DATA",
        "src/main.rs:hidden",
        ".git::$INDEX_ALLOCATION/config",
        "C:x",
        "C:/Windows",
        "CON",
        "nul",
        "nul.txt",
        "src/COM1",
        "lpt1.log",
        "CONOUT$",
        ".env.",
        ".env ",
        "src.",
        "a<b",
        "a|b",
        "a?",
        "a*",
        "a\"b",
    ] {
        let err = e.tree.read(OWNER, f(p)).await.unwrap_err();
        assert!(refused(err.code), "read {p:?}: {err}");
        let err = e.tree.write(OWNER, f(p), b"x".to_vec(), None).await.unwrap_err();
        assert!(refused(err.code), "write {p:?}: {err}");
        let err = e.tree.create(OWNER, f(p), false).await.unwrap_err();
        assert!(refused(err.code), "create {p:?}: {err}");
        let err = e
            .tree
            .rename(OWNER, f("src/main.rs"), p.to_string())
            .await
            .unwrap_err();
        assert!(refused(err.code), "rename to {p:?}: {err}");
    }
    // Nothing was made, and the files are as they were.
    assert_eq!(std::fs::read(e.root.join(".env")).unwrap(), b"TOKEN=1\n");
    assert_eq!(
        std::fs::read(e.root.join("src/main.rs")).unwrap(),
        b"fn main() {}\n"
    );
    let names: Vec<String> = std::fs::read_dir(&e.root)
        .unwrap()
        .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [".claude", ".env", ".git", ".ssh", "CLAUDE.md", "src"],
        "{names:?}"
    );
    outside_intact(&e);
}

#[tokio::test]
async fn letter_case_and_stream_names_do_not_hide_secrets() {
    let e = env();
    let peer = Access::peer(Role::Editor);
    for p in [".ENV", ".Env", ".SSH/id_ed25519", ".ssh/ID_ED25519", "claude.md"] {
        let err = e.tree.read(peer, f(p)).await;
        let ok_for_tool_config = p == "claude.md" && err.is_ok();
        assert!(
            ok_for_tool_config || err.as_ref().is_err_and(|e| e.code == ErrorCode::Forbidden),
            "{p:?}: {err:?}"
        );
    }
    // Tool configuration in another letter case is still read-only for an editor.
    let err = e
        .tree
        .write(peer, f("claude.md"), b"x".to_vec(), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(std::fs::read(e.root.join("CLAUDE.md")).unwrap(), b"be nice\n");
    // The secret names themselves fold a stream part away.
    for n in [".env:x", ".ssh:y", "id_rsa:z"] {
        assert!(smurg_files::is_secret_name(std::ffi::OsStr::new(n)), "{n}");
    }
    assert!(smurg_files::is_git_name(std::ffi::OsStr::new(
        ".git::$INDEX_ALLOCATION"
    )));
}

#[tokio::test]
async fn short_names_do_not_reach_secrets_or_tool_configuration() {
    let e = env();
    let Some(env_alias) = short_name(&e.root.join(".env")) else {
        eprintln!("skipped: this volume makes no short 8.3 names");
        return;
    };
    let peer = Access::peer(Role::Editor);
    // Read through the alias: resolved to `.env`, a secret.
    assert_eq!(
        e.tree.read(peer, f(&env_alias)).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    // Delete and rename take the final name literally: an alias is refused, for everyone.
    for access in [peer, Access::owner(OWNER)] {
        let err = e.tree.delete(access, f(&env_alias)).await.unwrap_err();
        assert!(refused(err.code), "{err}");
        let err = e
            .tree
            .rename(access, f(&env_alias), "plain.txt".into())
            .await
            .unwrap_err();
        assert!(refused(err.code), "{err}");
    }
    assert_eq!(std::fs::read(e.root.join(".env")).unwrap(), b"TOKEN=1\n");
    if let Some(ssh) = short_name(&e.root.join(".ssh")) {
        // `config` is no secret by its name: only the resolved `.ssh` makes it one.
        let err = e.tree.read(peer, f(&format!("{ssh}/config"))).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{ssh}: {err}");
    }
    if let Some(claude) = short_name(&e.root.join("CLAUDE.md")) {
        let err = e
            .tree
            .write(peer, f(&claude), b"x".to_vec(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{claude}: {err}");
        let err = e.tree.delete(peer, f(&claude)).await.unwrap_err();
        assert!(refused(err.code), "{claude}: {err}");
        assert_eq!(std::fs::read(e.root.join("CLAUDE.md")).unwrap(), b"be nice\n");
    }
    if let Some(git) = short_name(&e.root.join(".git")) {
        let err = e.tree.read(OWNER, f(&format!("{git}/config"))).await.unwrap_err();
        assert!(refused(err.code), "{git}: {err}");
    }
}

#[tokio::test]
async fn junctions_to_the_outside_are_refused_and_inside_ones_work() {
    let e = env();
    if !junction(&e.out, &e.root.join("out")) || !junction(&e.out, &e.root.join("src/mid")) {
        eprintln!("skipped: could not make a junction");
        return;
    }
    for p in ["out/secret.txt", "src/mid/secret.txt", "out"] {
        let err = e.tree.read(OWNER, f(p)).await.unwrap_err();
        assert!(refused(err.code), "read {p:?}: {err}");
    }
    for p in ["out/new.txt", "src/mid/secret.txt"] {
        let err = e
            .tree
            .write(OWNER, f(p), b"pwned".to_vec(), None)
            .await
            .unwrap_err();
        assert!(refused(err.code), "write {p:?}: {err}");
        let err = e.tree.create(OWNER, f(p), false).await.unwrap_err();
        assert!(refused(err.code), "create {p:?}: {err}");
    }
    assert!(e.tree.list(OWNER, f("out"), false).await.is_err());
    let top = e.tree.list(OWNER, f(""), false).await.unwrap();
    assert!(top.iter().all(|x| x.path != "out"), "{top:?}");
    outside_intact(&e);
    // Deleting the junction removes the junction, never what it points to.
    e.tree.delete(OWNER, f("out")).await.unwrap();
    assert!(std::fs::symlink_metadata(e.root.join("out")).is_err());
    outside_intact(&e);

    // A junction to a folder inside the root is followed when it is resolved.
    if !junction(&e.root.join("src"), &e.root.join("alias")) {
        eprintln!("skipped the inside part: could not make a junction");
        return;
    }
    assert_eq!(
        e.tree.read(OWNER, f("alias/main.rs")).await.unwrap().data,
        b"fn main() {}\n"
    );
    // But not into a secret folder for a peer.
    if junction(&e.root.join(".ssh"), &e.root.join("keys")) {
        let err = e
            .tree
            .read(Access::peer(Role::Editor), f("keys/config"))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
    }
}

#[tokio::test]
async fn symbolic_links_to_the_outside_are_refused() {
    let e = env();
    if let Err(err) = std::os::windows::fs::symlink_file(e.out.join("secret.txt"), e.root.join("secret")) {
        eprintln!("skipped: cannot make a symbolic link here ({err})");
        return;
    }
    assert_eq!(
        e.tree.read(OWNER, f("secret")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let err = e
        .tree
        .write(OWNER, f("secret"), b"pwned".to_vec(), None)
        .await
        .unwrap_err();
    assert!(refused(err.code), "{err}");
    let top = e.tree.list(OWNER, f(""), false).await.unwrap();
    assert!(top.iter().all(|x| x.path != "secret"), "{top:?}");
    outside_intact(&e);
    if std::os::windows::fs::symlink_dir(&e.out, e.root.join("dirlink")).is_ok() {
        let err = e.tree.read(OWNER, f("dirlink/secret.txt")).await.unwrap_err();
        assert!(refused(err.code), "{err}");
        e.tree.delete(OWNER, f("dirlink")).await.unwrap();
        outside_intact(&e);
    }
}

#[tokio::test]
async fn names_that_are_not_unicode_are_hidden() {
    use std::os::windows::ffi::OsStringExt;
    let e = env();
    // "a", an unpaired surrogate, "b": NTFS takes it, Rust's strings cannot hold it.
    let bad = std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62]);
    if let Err(err) = std::fs::write(e.root.join("src").join(&bad), b"x") {
        eprintln!("skipped: the file system refuses the name ({err})");
        return;
    }
    let list = e.tree.list(OWNER, f("src"), false).await.unwrap();
    let names: Vec<&str> = list.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(names, ["src/main.rs"]);
}

#[tokio::test]
async fn write_replaces_the_file_and_keeps_it_hidden() {
    let e = env();
    std::fs::write(e.root.join("notes.txt"), b"one").unwrap();
    // `attrib +h` marks the file hidden.
    let hidden = std::process::Command::new("attrib")
        .arg("+h")
        .arg(e.root.join("notes.txt"))
        .status()
        .is_ok_and(|s| s.success());
    let r = e.tree.read(OWNER, f("notes.txt")).await.unwrap();
    e.tree
        .write(OWNER, f("notes.txt"), b"two".to_vec(), Some(r.modified))
        .await
        .unwrap();
    assert_eq!(std::fs::read(e.root.join("notes.txt")).unwrap(), b"two");
    if hidden {
        use std::os::windows::fs::MetadataExt;
        let attrs = std::fs::metadata(e.root.join("notes.txt"))
            .unwrap()
            .file_attributes();
        assert_ne!(attrs & 0x2, 0, "the hidden attribute was kept");
    }
    let leftovers: Vec<_> = std::fs::read_dir(&e.root)
        .unwrap()
        .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".smurg-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}
