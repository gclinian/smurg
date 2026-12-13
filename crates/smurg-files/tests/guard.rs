//! The path guard against hostile paths and trees. Every test works in its own temporary folder.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure
use smurg_files::{FileTree, IgnoreOptions, Roots};
use smurg_proto::ErrorCode;
#[cfg(unix)]
use smurg_proto::types::FileKind;
use smurg_proto::types::{FileRef, Role};
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

const OWNER: Role = Role::Agent;

struct Env {
    _t: tempfile::TempDir,
    #[cfg_attr(not(unix), allow(dead_code))] // only the Unix-only tests make files in it
    root: PathBuf,
    out: PathBuf,
    tree: FileTree,
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ws");
    let out = t.path().join("outside");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(root.join("src/main.rs"), b"fn main() {}\n").unwrap();
    std::fs::write(root.join(".git/config"), b"[core]\n").unwrap();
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

#[cfg(unix)]
fn names(entries: &[smurg_proto::types::FileEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.path.as_str()).collect()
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

#[tokio::test]
async fn dot_dot_and_absolute_paths_are_refused() {
    let e = env();
    for p in [
        "../outside/secret.txt",
        "src/../../outside/secret.txt",
        "src/..",
        "./src/main.rs",
        "/etc/passwd",
        "src//main.rs",
        "src/",
        "src\\..\\..\\outside",
        "a\0b",
    ] {
        let err = e.tree.read(OWNER, f(p)).await.unwrap_err();
        assert!(refused(err.code), "{p:?}: {err}");
        let err = e.tree.write(OWNER, f(p), b"x".to_vec(), None).await.unwrap_err();
        assert!(refused(err.code), "{p:?}: {err}");
    }
    outside_intact(&e);
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn git_folder_and_look_alikes_are_refused_and_hidden() {
    let e = env();
    for p in [
        ".git/config",
        ".GIT/config",
        "src/.Git",
        ".git",
        ".git./config",
        ".git /config",
        ".g\u{200c}it/config",
        "\u{feff}.git/config",
        "git~1/config",
    ] {
        let err = e.tree.read(OWNER, f(p)).await.unwrap_err();
        assert!(refused(err.code), "{p:?}: {err}");
        let err = e.tree.create(OWNER, f(p), true).await.unwrap_err();
        assert!(refused(err.code), "{p:?}: {err}");
    }
    let list = e.tree.list(OWNER, f(""), true).await.unwrap();
    assert!(names(&list).iter().all(|n| !n.contains(".git")), "{list:?}");
    // A link inside the folder that leads into .git is refused and hidden.
    symlink(".git", e.root.join("g")).unwrap();
    symlink(".git/config", e.root.join("gc")).unwrap();
    assert_eq!(
        e.tree.read(OWNER, f("g/config")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        e.tree.read(OWNER, f("gc")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let list = e.tree.list(OWNER, f(""), false).await.unwrap();
    assert_eq!(names(&list), ["src"]);
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn links_to_the_outside_are_refused_everywhere() {
    let e = env();
    symlink(&e.out, e.root.join("out")).unwrap(); // a folder link
    symlink(e.out.join("secret.txt"), e.root.join("secret")).unwrap(); // a file link
    symlink(&e.out, e.root.join("src/mid")).unwrap(); // a link in the middle of a path
    symlink("../../outside/secret.txt", e.root.join("src/rel")).unwrap(); // relative
    for p in ["out/secret.txt", "secret", "src/mid/secret.txt", "src/rel", "out"] {
        let err = e.tree.read(OWNER, f(p)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{p:?}: {err}");
        let err = e
            .tree
            .write(OWNER, f(p), b"pwned".to_vec(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{p:?}: {err}");
    }
    for p in ["out/new.txt", "src/mid/new.txt"] {
        assert_eq!(
            e.tree.create(OWNER, f(p), false).await.unwrap_err().code,
            ErrorCode::Forbidden,
            "{p}"
        );
        assert_eq!(
            e.tree.create(OWNER, f(p), true).await.unwrap_err().code,
            ErrorCode::Forbidden,
            "{p}"
        );
        let r = e
            .tree
            .rename(OWNER, f("src/main.rs"), p.to_string())
            .await
            .unwrap_err();
        assert_eq!(r.code, ErrorCode::Forbidden, "{p}");
    }
    let err = e.tree.list(OWNER, f("out"), false).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = e.tree.delete(OWNER, f("out/secret.txt")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    // Listings hide them.
    let list = e.tree.list(OWNER, f(""), true).await.unwrap();
    assert_eq!(names(&list), ["src", "src/main.rs"]);
    outside_intact(&e);
    // Deleting or renaming the link acts on the link, never on what it points to.
    e.tree.delete(OWNER, f("secret")).await.unwrap();
    e.tree.rename(OWNER, f("out"), "out2".into()).await.unwrap();
    e.tree.delete(OWNER, f("out2")).await.unwrap();
    assert!(!e.root.join("out2").exists() && std::fs::symlink_metadata(e.root.join("out2")).is_err());
    outside_intact(&e);
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn dangling_links_are_refused() {
    let e = env();
    symlink(e.out.join("not-yet"), e.root.join("dangling")).unwrap();
    symlink("nowhere", e.root.join("dangling2")).unwrap();
    for p in ["dangling", "dangling2", "dangling/x"] {
        let err = e.tree.write(OWNER, f(p), b"x".to_vec(), None).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{p}: {err}");
        assert!(e.tree.read(OWNER, f(p)).await.is_err());
    }
    assert!(!e.out.join("not-yet").exists());
    assert_eq!(names(&e.tree.list(OWNER, f(""), false).await.unwrap()), ["src"]);
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn links_inside_the_folder_work() {
    let e = env();
    symlink("src", e.root.join("alias")).unwrap();
    symlink("src/main.rs", e.root.join("main-link.rs")).unwrap();
    assert_eq!(
        e.tree.read(OWNER, f("alias/main.rs")).await.unwrap().data,
        b"fn main() {}\n"
    );
    assert_eq!(
        e.tree.read(OWNER, f("main-link.rs")).await.unwrap().data,
        b"fn main() {}\n"
    );
    let list = e.tree.list(OWNER, f(""), false).await.unwrap();
    assert_eq!(names(&list), ["alias", "src", "main-link.rs"]);
    assert_eq!(list[0].kind, FileKind::Dir);
    assert_eq!(list[2].kind, FileKind::File);
    // A recursive listing does not descend into a link (no cycles, no duplicates).
    symlink(".", e.root.join("src/loop")).unwrap();
    let list = e.tree.list(OWNER, f(""), true).await.unwrap();
    assert_eq!(
        names(&list),
        ["alias", "src", "src/loop", "src/main.rs", "main-link.rs"]
    );
    // Writing through an inside link writes the target.
    e.tree
        .write(OWNER, f("main-link.rs"), b"// new\n".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(e.root.join("src/main.rs")).unwrap(), b"// new\n");
    assert!(
        std::fs::symlink_metadata(e.root.join("main-link.rs"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[tokio::test]
async fn long_names_and_paths_are_refused() {
    let e = env();
    let long = "a".repeat(256);
    assert_eq!(
        e.tree.create(OWNER, f(&long), false).await.unwrap_err().code,
        ErrorCode::BadRequest
    );
    let deep = vec!["d"; 2100].join("/");
    assert_eq!(
        e.tree.read(OWNER, f(&deep)).await.unwrap_err().code,
        ErrorCode::BadRequest
    );
    let ok = "b".repeat(255);
    e.tree.create(OWNER, f(&ok), false).await.unwrap();
    // The temporary name of an atomic write does not depend on the name's length.
    e.tree.write(OWNER, f(&ok), b"x".to_vec(), None).await.unwrap();
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn names_that_are_not_utf8_are_hidden() {
    let e = env();
    let bad = OsStr::from_bytes(b"caf\xe9.txt");
    // macOS file systems refuse a name that is not UTF-8 ("Illegal byte sequence"), so such a file
    // cannot exist there and there is nothing to hide. Everywhere else the files must be made.
    match std::fs::write(e.root.join(bad), b"latin-1 name") {
        Ok(()) => {}
        Err(err) if cfg!(target_os = "macos") => {
            eprintln!("skipped: this file system refuses the name ({err})");
            return;
        }
        Err(err) => panic!("{err}"),
    }
    std::fs::create_dir(e.root.join(OsStr::from_bytes(b"\xff\xfe"))).unwrap();
    let list = e.tree.list(OWNER, f(""), true).await.unwrap();
    assert_eq!(names(&list), ["src", "src/main.rs"]);
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn special_files_are_refused_and_hidden() {
    let e = env();
    // The `mkfifo` program, not rustix's `mkfifoat`: rustix has no such call on macOS.
    let made = std::process::Command::new("mkfifo")
        .arg(e.root.join("fifo"))
        .status()
        .unwrap();
    assert!(made.success(), "mkfifo failed");
    let _sock = std::os::unix::net::UnixListener::bind(e.root.join("sock")).unwrap();
    // A read of a FIFO must not block: it is refused before any open.
    let err = tokio::time::timeout(std::time::Duration::from_secs(5), e.tree.read(OWNER, f("fifo")))
        .await
        .expect("read of a FIFO blocked")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        e.tree.read(OWNER, f("sock")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        e.tree
            .write(OWNER, f("fifo"), b"x".to_vec(), None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(names(&e.tree.list(OWNER, f(""), false).await.unwrap()), ["src"]);
    // A link to a device inside... /dev is outside the folder anyway.
    symlink("/dev/zero", e.root.join("zero")).unwrap();
    assert_eq!(
        e.tree.read(OWNER, f("zero")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn worktrees_are_separate_roots() {
    let t = tempfile::tempdir().unwrap();
    let main = t.path().join("ws");
    let wt = t.path().join("ws.worktrees/feature");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(main.join("a.txt"), b"main").unwrap();
    std::fs::write(wt.join("a.txt"), b"feature").unwrap();
    // A link in the worktree to the main folder leaves the worktree's root: refused.
    symlink(&main, wt.join("to-main")).unwrap();
    let roots = Roots::new(&main).unwrap().with_worktree("feature", &wt).unwrap();
    let tree = FileTree::new(roots, IgnoreOptions { global: false });
    let w = |p: &str| FileRef {
        worktree: Some("feature".into()),
        path: p.into(),
    };
    assert_eq!(tree.read(OWNER, w("a.txt")).await.unwrap().data, b"feature");
    assert_eq!(tree.read(OWNER, f("a.txt")).await.unwrap().data, b"main");
    assert_eq!(
        tree.read(OWNER, w("to-main/a.txt")).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let unknown = FileRef {
        worktree: Some("nope".into()),
        path: "a.txt".into(),
    };
    assert_eq!(
        tree.read(OWNER, unknown).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    let bad_name = FileRef {
        worktree: Some("../ws".into()),
        path: "a.txt".into(),
    };
    assert!(refused(tree.read(OWNER, bad_name).await.unwrap_err().code));
    // resolve() gives a path inside the right root.
    let p = tree.roots().resolve(&w("a.txt")).unwrap();
    assert!(p.starts_with(std::fs::canonicalize(&wt).unwrap()));
}

#[cfg(unix)] // symbolic links or other Unix-only files
#[test]
fn resolve_stays_inside() {
    let e = env();
    let roots = e.tree.roots();
    let canon = std::fs::canonicalize(&e.root).unwrap();
    assert_eq!(
        roots.resolve(&f("src/main.rs")).unwrap(),
        canon.join("src/main.rs")
    );
    assert_eq!(
        roots.resolve(&f("src/new/deeper.txt")).unwrap(),
        canon.join("src/new/deeper.txt")
    );
    assert_eq!(roots.resolve(&f("")).unwrap(), canon);
    symlink(&e.out, e.root.join("out")).unwrap();
    assert_eq!(roots.resolve(&f("out/x")).unwrap_err().code, ErrorCode::Forbidden);
    // A file used as a folder.
    let r = roots.resolve(&f("src/main.rs/x"));
    assert!(r.is_err() || r.unwrap().starts_with(&canon));
    assert!(Path::new(&canon).is_absolute());
}
