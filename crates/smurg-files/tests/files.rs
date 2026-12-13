//! files.list/read/write/create/rename/delete, roles and the watcher, in temporary folders.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure
use smurg_files::{FileTree, FileWatcher, FilesChanged, IgnoreOptions, Roots, WatchOptions};
use smurg_proto::ErrorCode;
use smurg_proto::peer::MAX_FILE_BYTES;
use smurg_proto::types::{FileKind, FileRef, Role};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

const OWNER: Role = Role::Agent;

fn setup() -> (tempfile::TempDir, PathBuf, FileTree) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ws");
    std::fs::create_dir_all(root.join(".git/info")).unwrap();
    let tree = FileTree::new(Roots::new(&root).unwrap(), IgnoreOptions { global: false });
    (t, root, tree)
}

fn f(p: &str) -> FileRef {
    FileRef {
        worktree: None,
        path: p.into(),
    }
}

fn paths(v: &[smurg_proto::types::FileEntry]) -> Vec<String> {
    v.iter().map(|e| e.path.clone()).collect()
}

#[tokio::test]
async fn list_order_kinds_and_ignores() {
    let (_t, root, tree) = setup();
    for d in ["b-dir", "A-dir", "node_modules/x", "build", "keep/sub"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for (p, c) in [
        ("zeta.txt", "z"),
        ("Alpha.txt", "aa"),
        ("beta.log", "b"),
        ("important.log", "i"),
        ("node_modules/x/m.js", "m"),
        ("build/out.o", "o"),
        ("keep/sub/a.tmp", "t"),
        ("keep/sub/b.rs", "b"),
        ("excluded.txt", "e"),
    ] {
        std::fs::write(root.join(p), c).unwrap();
    }
    std::fs::write(
        root.join(".gitignore"),
        "node_modules/\n*.log\n!important.log\nbuild\n",
    )
    .unwrap();
    std::fs::write(root.join("keep/.gitignore"), "*.tmp\n").unwrap();
    std::fs::write(root.join(".git/info/exclude"), "excluded.txt\n").unwrap();
    let top = tree.list(OWNER, f(""), false).await.unwrap();
    assert_eq!(
        paths(&top),
        [
            "A-dir",
            "b-dir",
            "keep",
            ".gitignore",
            "Alpha.txt",
            "important.log",
            "zeta.txt"
        ]
    );
    assert_eq!(top[0].kind, FileKind::Dir);
    assert_eq!(top[0].size, 0);
    let alpha = &top[4];
    assert_eq!((alpha.kind, alpha.size), (FileKind::File, 2));
    assert!(alpha.modified > 1_600_000_000_000);
    let all = tree.list(OWNER, f(""), true).await.unwrap();
    assert_eq!(
        paths(&all),
        [
            "A-dir",
            "b-dir",
            "keep",
            "keep/sub",
            "keep/sub/b.rs",
            "keep/.gitignore",
            ".gitignore",
            "Alpha.txt",
            "important.log",
            "zeta.txt"
        ]
    );
    let sub = tree.list(OWNER, f("keep/sub"), false).await.unwrap();
    assert_eq!(paths(&sub), ["keep/sub/b.rs"]);
    // Listing inside an ignored folder shows nothing; a missing folder is not_found; a file is refused.
    assert!(
        tree.list(OWNER, f("node_modules"), false)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tree.list(OWNER, f("nope"), false).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert!(tree.list(OWNER, f("zeta.txt"), false).await.is_err());
}

#[tokio::test]
async fn read_reports_size_binary_and_modified() {
    let (_t, root, tree) = setup();
    std::fs::write(root.join("t.txt"), "héllo\r\n").unwrap();
    std::fs::write(root.join("b.bin"), [1u8, 0, 2, 3]).unwrap();
    std::fs::write(root.join("latin1.txt"), [b'c', b'a', b'f', 0xe9]).unwrap();
    let d = tree.read(Role::Viewer, f("t.txt")).await.unwrap();
    assert_eq!(d.data, "héllo\r\n".as_bytes());
    assert!(!d.binary);
    assert!(d.modified > 0);
    assert!(tree.read(OWNER, f("b.bin")).await.unwrap().binary);
    assert!(tree.read(OWNER, f("latin1.txt")).await.unwrap().binary);
    std::fs::write(root.join("big"), vec![b'a'; MAX_FILE_BYTES + 1]).unwrap();
    assert_eq!(
        tree.read(OWNER, f("big")).await.unwrap_err().code,
        ErrorCode::TooLarge
    );
    std::fs::write(root.join("max"), vec![b'a'; MAX_FILE_BYTES]).unwrap();
    assert_eq!(
        tree.read(OWNER, f("max")).await.unwrap().data.len(),
        MAX_FILE_BYTES
    );
    assert_eq!(
        tree.read(OWNER, f("missing")).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    std::fs::create_dir(root.join("d")).unwrap();
    assert_eq!(
        tree.read(OWNER, f("d")).await.unwrap_err().code,
        ErrorCode::BadRequest
    );
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn write_is_atomic_keeps_mode_and_detects_conflicts() {
    let (_t, root, tree) = setup();
    let p = root.join("run.sh");
    std::fs::write(&p, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o750)).unwrap();
    let ino_before = std::fs::metadata(&p).unwrap();
    let r = tree.read(OWNER, f("run.sh")).await.unwrap();
    let m = tree
        .write(
            OWNER,
            f("run.sh"),
            b"#!/bin/sh\necho hi\n".to_vec(),
            Some(r.modified),
        )
        .await
        .unwrap();
    let meta = std::fs::metadata(&p).unwrap();
    assert_eq!(meta.permissions().mode() & 0o7777, 0o750);
    assert_eq!(std::fs::read(&p).unwrap(), b"#!/bin/sh\necho hi\n");
    assert_eq!(tree.read(OWNER, f("run.sh")).await.unwrap().modified, m);
    use std::os::unix::fs::MetadataExt;
    assert_ne!(
        meta.ino(),
        ino_before.ino(),
        "replaced by rename, not rewritten in place"
    );
    // A stale `if_modified` is a conflict and changes nothing.
    let err = tree
        .write(
            OWNER,
            f("run.sh"),
            b"stale".to_vec(),
            Some(r.modified.wrapping_sub(1)),
        )
        .await;
    assert_eq!(err.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(std::fs::read(&p).unwrap(), b"#!/bin/sh\necho hi\n");
    // `if_modified` on a file that is gone is a conflict; without it the file is created.
    let err = tree
        .write(OWNER, f("new.txt"), b"x".to_vec(), Some(1))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    tree.write(OWNER, f("new.txt"), b"x".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"x");
    // Missing parent, a folder, too large.
    assert_eq!(
        tree.write(OWNER, f("no/such.txt"), b"x".to_vec(), None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    std::fs::create_dir(root.join("dir")).unwrap();
    assert_eq!(
        tree.write(OWNER, f("dir"), b"x".to_vec(), None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::BadRequest
    );
    assert_eq!(
        tree.write(OWNER, f("huge"), vec![0; MAX_FILE_BYTES + 1], None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::TooLarge
    );
    // No temporary file is left behind.
    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".smurg-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn create_rename_delete() {
    let (_t, root, tree) = setup();
    tree.create(OWNER, f("docs"), true).await.unwrap();
    tree.create(OWNER, f("docs/a.md"), false).await.unwrap();
    assert!(root.join("docs/a.md").is_file());
    assert_eq!(
        tree.create(OWNER, f("docs/a.md"), false).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        tree.create(OWNER, f("docs"), true).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        tree.create(OWNER, f("x/y"), false).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    std::fs::write(root.join("docs/b.md"), "b").unwrap();
    let err = tree
        .rename(OWNER, f("docs/a.md"), "docs/b.md".into())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(std::fs::read(root.join("docs/b.md")).unwrap(), b"b");
    tree.rename(OWNER, f("docs/a.md"), "c.md".into()).await.unwrap();
    assert!(root.join("c.md").is_file() && !root.join("docs/a.md").exists());
    assert!(tree.rename(OWNER, f("c.md"), "../c.md".into()).await.is_err());
    assert!(tree.rename(OWNER, f("c.md"), ".git/c.md".into()).await.is_err());
    assert_eq!(
        tree.rename(OWNER, f("gone"), "x".into()).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        tree.rename(OWNER, f("docs"), "docs/inner".into())
            .await
            .unwrap_err()
            .code,
        ErrorCode::BadRequest
    );

    assert_eq!(
        tree.delete(OWNER, f("docs")).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    tree.delete(OWNER, f("docs/b.md")).await.unwrap();
    tree.delete(OWNER, f("docs")).await.unwrap();
    assert!(!root.join("docs").exists());
    assert_eq!(
        tree.delete(OWNER, f("")).await.unwrap_err().code,
        ErrorCode::BadRequest
    );
    assert_eq!(
        tree.delete(OWNER, f("docs")).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn roles_are_enforced() {
    let (_t, root, tree) = setup();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    assert!(tree.list(Role::Viewer, f(""), false).await.is_ok());
    assert!(tree.read(Role::Viewer, f("a.txt")).await.is_ok());
    for err in [
        tree.write(Role::Viewer, f("a.txt"), b"x".to_vec(), None).await,
        tree.create(Role::Viewer, f("b.txt"), false).await.map(|_| 0),
        tree.rename(Role::Viewer, f("a.txt"), "c.txt".into())
            .await
            .map(|_| 0),
        tree.delete(Role::Viewer, f("a.txt")).await.map(|_| 0),
    ] {
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
    }
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"a");
    tree.write(Role::Editor, f("a.txt"), b"e".to_vec(), None)
        .await
        .unwrap();
    tree.create(Role::Editor, f("b.txt"), false).await.unwrap();
}

async fn next_change(rx: &mut tokio::sync::mpsc::Receiver<FilesChanged>) -> Option<FilesChanged> {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .ok()
        .flatten()
}

#[tokio::test]
async fn watcher_reports_coalesced_changes_without_git_or_ignored() {
    let (_t, root, tree) = setup();
    std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
    std::fs::create_dir(root.join("target")).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let opts = WatchOptions {
        coalesce: Duration::from_millis(100),
        ignore: IgnoreOptions { global: false },
    };
    let _w = FileWatcher::start(&tree.roots(), tx, opts).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut seen = std::collections::BTreeSet::new();
    let all = |seen: &std::collections::BTreeSet<String>| {
        seen.contains("a.txt") && seen.contains("b.txt") && seen.contains("c.txt")
    };
    // The files are written again until every change was reported: on macOS the system's watcher may
    // not be running yet when `start` returns, and it does not report what changed before that (seen
    // on a busy CI runner).
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut round = 0u32;
    while !all(&seen) {
        assert!(
            std::time::Instant::now() < deadline,
            "no change reported, only {seen:?}"
        );
        round += 1;
        std::fs::write(root.join(".git/HEAD"), format!("ref {round}")).unwrap();
        std::fs::write(root.join("target/out.o"), format!("o {round}")).unwrap();
        std::fs::write(root.join("debug.log"), format!("l {round}")).unwrap();
        std::fs::write(root.join("a.txt"), format!("1 {round}")).unwrap();
        std::fs::write(root.join("a.txt"), format!("2 {round}")).unwrap();
        std::fs::write(root.join("b.txt"), format!("b {round}")).unwrap();
        // Our own atomic writes do not show their temporary files.
        tree.write(OWNER, f("c.txt"), format!("c {round}").into_bytes(), None)
            .await
            .unwrap();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
            assert_eq!(ev.worktree, None);
            seen.extend(ev.paths);
            if all(&seen) {
                break;
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(ev) = rx.try_recv() {
        seen.extend(ev.paths);
    }
    for bad in ["debug.log", "target/out.o", "target", ".git/HEAD", ".git"] {
        assert!(!seen.contains(bad), "{bad} reported: {seen:?}");
    }
    assert!(seen.iter().all(|p| !p.contains(".smurg-tmp-")), "{seen:?}");
}

#[tokio::test]
async fn watcher_bounds_its_pending_set() {
    let (_t, root, tree) = setup();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let opts = WatchOptions {
        coalesce: Duration::from_millis(300),
        ignore: IgnoreOptions { global: false },
    };
    let _w = FileWatcher::start(&tree.roots(), tx, opts).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    for i in 0..(smurg_files::watch::MAX_PENDING_PATHS + 100) {
        std::fs::write(root.join(format!("f{i}")), "x").unwrap();
    }
    // Too many changes in one window collapse into "" (list again).
    let mut got_rescan = false;
    while let Some(ev) = next_change(&mut rx).await {
        if ev.paths == [""] {
            got_rescan = true;
            break;
        }
        assert!(ev.paths.len() <= smurg_files::watch::MAX_PENDING_PATHS);
    }
    assert!(got_rescan);
}

/// The secret rule for other machines: `.env` files and the `.ssh`, `.aws`, `.gnupg`, `.smurg` folders
/// are refused (and hidden from listings) with `Access::peer`; the owner sees and reads everything.
#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn secret_files_are_kept_from_peers() {
    use smurg_files::{Access, is_secret_path};
    let (_t, root, tree) = setup();
    for d in [".ssh", ".aws", ".gnupg", ".smurg/run", "config", "src"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for (p, c) in [
        (".env", "TOKEN=1"),
        (".env.local", "TOKEN=2"),
        ("config/.ENV.Production", "TOKEN=3"),
        (".ssh/id_ed25519", "KEY"),
        (".aws/credentials", "AWS"),
        (".gnupg/x", "G"),
        (".smurg/run/owner.token", "T"),
        ("src/main.rs", "fn main() {}"),
        (".envrc", "use nix"),
        ("env.txt", "ok"),
    ] {
        std::fs::write(root.join(p), c).unwrap();
    }
    std::os::unix::fs::symlink(root.join(".env"), root.join("src/innocent.txt")).unwrap();
    std::os::unix::fs::symlink(root.join(".ssh"), root.join("keys")).unwrap();

    let peer = Access::peer(Role::Editor);
    let viewer = Access::peer(Role::Viewer);
    // Listings: hidden for a peer, shown to the owner.
    let all = paths(&tree.list(OWNER, f(""), true).await.unwrap());
    for p in [
        ".env",
        ".env.local",
        ".ssh/id_ed25519",
        "config/.ENV.Production",
        "keys",
    ] {
        assert!(all.contains(&p.to_string()), "owner sees {p}: {all:?}");
    }
    let seen = paths(&tree.list(viewer, f(""), true).await.unwrap());
    assert_eq!(
        seen,
        vec!["config", "src", "src/main.rs", ".envrc", "env.txt"],
        "{seen:?}"
    );
    for dir in [".ssh", "keys", ".smurg/run", ".SSH."] {
        let e = tree.list(viewer, f(dir), false).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{dir}: {e}");
    }
    // A secret path that does not exist is refused the same way (nothing is told about what exists).
    let e = tree.read(viewer, f(".ssh/id_rsa_missing")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    // Reads: named directly, through a different letter case or a link: refused for a peer.
    for p in [
        ".env",
        ".env.local",
        "config/.ENV.Production",
        ".ssh/id_ed25519",
        "keys/id_ed25519",
        ".aws/credentials",
        ".gnupg/x",
        ".smurg/run/owner.token",
        "src/innocent.txt",
    ] {
        let e = tree.read(viewer, f(p)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{p}: {e}");
        assert!(tree.read(OWNER, f(p)).await.is_ok(), "the owner reads {p}");
    }
    assert!(tree.read(viewer, f(".envrc")).await.is_ok());
    assert!(tree.read(viewer, f("src/main.rs")).await.is_ok());
    // Writes, creates, renames and deletes: refused for a peer with the editor role too.
    for p in [
        ".env",
        ".ssh/authorized_keys",
        "src/innocent.txt",
        "config/.env.new",
    ] {
        let e = tree.write(peer, f(p), b"x".to_vec(), None).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "write {p}: {e}");
    }
    assert_eq!(std::fs::read(root.join(".env")).unwrap(), b"TOKEN=1");
    assert!(!root.join(".ssh/authorized_keys").exists());
    let e = tree.create(peer, f(".aws/config"), false).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    let e = tree
        .rename(peer, f("env.txt"), ".env.prod".into())
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    let e = tree
        .rename(peer, f(".env"), "visible.txt".into())
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    let e = tree.delete(peer, f(".gnupg/x")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden);
    assert!(root.join(".gnupg/x").exists() && root.join(".env").exists());
    // Ordinary files stay editable for the peer.
    tree.write(peer, f("src/new.rs"), b"// hi".to_vec(), None)
        .await
        .unwrap();
    tree.rename(peer, f("src/new.rs"), "src/renamed.rs".into())
        .await
        .unwrap();
    tree.delete(peer, f("src/renamed.rs")).await.unwrap();

    for (p, secret) in [
        (".env", true),
        ("a/.env", true),
        (".Env.local", true),
        (".env.", true),
        (".env ", true),
        ("x/.ssh/y", true),
        (".aws", true),
        (".smurg", true),
        (".gnupg/pubring.kbx", true),
        (".envrc", false),
        ("env", false),
        ("my.env", false),
        ("ssh/config", false),
        ("", false),
    ] {
        assert_eq!(is_secret_path(p), secret, "{p:?}");
    }
}
