//! What another machine may not touch: tool configuration (read-only below the `agent` role) and the
//! secret list (never served). Review finding V2 and the secret hardening.

#![allow(clippy::unwrap_used, clippy::expect_used)]
// test helpers panic on failure
// The tree helpers serve the tests with symbolic links, which run on Unix only.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]
use smurg_files::{
    Access, Docs, DocsConfig, FileTree, IgnoreOptions, Roots, is_secret_name, is_secret_path,
    is_tool_config_name, is_tool_config_path,
};
use smurg_proto::ErrorCode;
use smurg_proto::types::{FileRef, Role};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const TOOL_MSG: &str =
    "this path holds tool configuration: only the owner or a member with the agent role can change it";

fn setup() -> (tempfile::TempDir, PathBuf, Arc<FileTree>) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("ws");
    std::fs::create_dir_all(root.join(".git/info")).unwrap();
    for d in [".claude", "pkg/.vscode", ".github/workflows", "src", "deep/a/b"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for (p, c) in [
        (".claude/settings.json", "{}"),
        ("CLAUDE.md", "be nice"),
        ("pkg/.vscode/tasks.json", "{}"),
        (".github/workflows/ci.yml", "on: push"),
        (".envrc", "use nix"),
        (".mcp.json", "{}"),
        (".gitignore", "target\n"),
        (".gitattributes", "* text=auto\n"),
        ("src/main.rs", "fn main() {}"),
        ("Makefile", "all:\n"),
        ("lefthook.yml", "pre-commit:\n"),
    ] {
        std::fs::write(root.join(p), c).unwrap();
    }
    let tree = Arc::new(FileTree::new(
        Roots::new(&root).unwrap(),
        IgnoreOptions { global: false },
    ));
    (t, root, tree)
}

fn f(p: &str) -> FileRef {
    FileRef {
        worktree: None,
        path: p.into(),
    }
}

fn assert_tool(e: smurg_files::FilesError, what: &str) {
    assert_eq!(e.code, ErrorCode::Forbidden, "{what}: {e}");
    assert_eq!(e.message, TOOL_MSG, "{what}");
}

#[test]
fn access_peer_sets_the_rule_from_the_role() {
    assert!(Access::peer(Role::Viewer).protect_tool_config);
    assert!(Access::peer(Role::Editor).protect_tool_config);
    assert!(!Access::peer(Role::Agent).protect_tool_config);
    assert!(Access::peer(Role::Agent).hide_secrets);
    let owner: Access = Role::Agent.into();
    assert!(!owner.protect_tool_config && !owner.hide_secrets);
}

#[test]
fn tool_config_names_are_folded() {
    for n in [
        ".claude",
        ".Claude",
        ".claude.",
        ".claude ",
        ".cl\u{200b}aude",
        ".cla\u{2066}ude",
        "CLAUDE.md",
        "claude.MD",
        "CLAUDE.local.md",
        "AGENTS.md",
        ".mcp.json",
        ".envrc",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        ".pnpmfile.cjs",
        ".tool-versions",
        ".bashrc",
        ".zshrc",
        ".profile",
        ".bash_profile",
        ".zprofile",
        ".vscode",
        ".idea",
        ".husky",
        ".devcontainer",
        ".github",
        ".cargo",
        ".gitattributes",
        ".gitmodules",
        ".gitconfig",
        ".pre-commit-config.yaml",
        ".Pre-Commit-Config.YAML",
        "lefthook.yml",
        "LEFTHOOK.yml",
        ".lefthook.yml",
    ] {
        assert!(is_tool_config_name(OsStr::new(n)), "{n:?}");
    }
    for n in [
        ".gitignore",
        "Makefile",
        "package.json",
        "claude.txt",
        "src",
        "github",
        "README.md",
        "pre-commit-config.yaml.txt",
        "lefthook.yaml.bak",
    ] {
        assert!(!is_tool_config_name(OsStr::new(n)), "{n:?}");
    }
    assert!(is_tool_config_path("a/b/.claude/settings.json"));
    assert!(is_tool_config_path("pkg/CLAUDE.md"));
    assert!(!is_tool_config_path("src/main.rs"));
}

#[test]
fn the_secret_list() {
    for n in [
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".NPMRC",
        ".pypirc",
        ".docker",
        ".kube",
        ".claude.json",
        ".credentials.json",
        "server.pem",
        "tls.KEY",
        "id_rsa",
        "id_rsa.pub",
        "id_ed25519",
        "id_ecdsa_sk",
        ".env",
        ".ssh",
    ] {
        assert!(is_secret_name(OsStr::new(n)), "{n:?}");
    }
    for n in ["keys.txt", "monkey", "pem", "readme.md", ".gitignore"] {
        assert!(!is_secret_name(OsStr::new(n)), "{n:?}");
    }
    for p in [
        ".config/gh/hosts.yml",
        ".config/gh",
        "home/.Config/GH/hosts.yml",
        ".claude/.credentials.json",
        "a/.docker/config.json",
        ".kube/config",
    ] {
        assert!(is_secret_path(p), "{p}");
    }
    for p in [".config/nvim/init.lua", "gh/.config", "src/gh.rs"] {
        assert!(!is_secret_path(p), "{p}");
    }
}

/// V2: a peer with the `editor` role wrote `.claude/settings.json` (a SessionStart hook), `CLAUDE.md`,
/// `.envrc` and `.mcp.json`. Now every change is refused, at any depth and through links; reading
/// stays allowed; the owner and an `agent` member may change them; ordinary files stay editable.
#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn editor_cannot_change_tool_configuration() {
    let (_t, root, tree) = setup();
    std::os::unix::fs::symlink(root.join(".claude"), root.join("src/cfg")).unwrap();
    std::os::unix::fs::symlink(root.join("CLAUDE.md"), root.join("notes.md")).unwrap();
    let editor = Access::peer(Role::Editor);
    let viewer = Access::peer(Role::Viewer);
    let agent = Access::peer(Role::Agent);

    for p in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".CLAUDE./settings.json",
        "CLAUDE.md",
        "deep/a/b/CLAUDE.md",
        "pkg/.vscode/tasks.json",
        ".github/workflows/ci.yml",
        ".github/dependabot.yml",
        ".envrc",
        ".mcp.json",
        ".gitattributes",
        ".husky/pre-commit",
        ".cargo/config.toml",
        ".pre-commit-config.yaml",
        "lefthook.yml",
        "pkg/.lefthook.yml",
        "src/cfg/settings.json",
        "notes.md",
    ] {
        let e = tree
            .write(editor, f(p), b"pwned".to_vec(), None)
            .await
            .unwrap_err();
        assert_tool(e, &format!("write {p}"));
    }
    assert_eq!(
        std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
        "{}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
        "be nice"
    );
    assert!(!root.join(".husky").exists());

    // Create, rename (both ends), delete.
    for (p, dir) in [
        (".husky", true),
        ("deep/.claude", true),
        (".claude/hooks.sh", false),
        ("AGENTS.md", false),
        ("x/.zshrc", false),
        (".pre-commit-config.yaml", false),
        ("sub/.lefthook.yml", false),
    ] {
        let e = tree.create(editor, f(p), dir).await.unwrap_err();
        assert_tool(e, &format!("create {p}"));
    }
    std::fs::write(root.join("src/plain.json"), "{}").unwrap();
    for to in [".claude/settings.local.json", "CLAUDE.local.md", "src/cfg/x.json"] {
        let e = tree
            .rename(editor, f("src/plain.json"), to.into())
            .await
            .unwrap_err();
        assert_tool(e, &format!("rename to {to}"));
    }
    let e = tree
        .rename(editor, f("CLAUDE.md"), "old.md".into())
        .await
        .unwrap_err();
    assert_tool(e, "rename from CLAUDE.md");
    let e = tree
        .rename(editor, f(".claude"), "dotclaude".into())
        .await
        .unwrap_err();
    assert_tool(e, "rename the folder");
    for p in [".claude/settings.json", "CLAUDE.md", ".envrc"] {
        let e = tree.delete(editor, f(p)).await.unwrap_err();
        assert_tool(e, &format!("delete {p}"));
    }

    // A viewer is refused by its role first; reading is allowed for both.
    assert_eq!(
        tree.write(viewer, f("CLAUDE.md"), b"x".to_vec(), None)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    for who in [editor, viewer] {
        assert_eq!(tree.read(who, f("CLAUDE.md")).await.unwrap().data, b"be nice");
        assert_eq!(
            tree.read(who, f(".claude/settings.json")).await.unwrap().data,
            b"{}"
        );
    }

    // Ordinary files, `.gitignore` and build files stay editable (build files cannot be covered).
    for p in ["src/main.rs", ".gitignore", "Makefile", "src/new.rs"] {
        tree.write(editor, f(p), b"ok".to_vec(), None).await.unwrap();
    }
    tree.rename(editor, f("src/new.rs"), "src/new2.rs".into())
        .await
        .unwrap();
    tree.delete(editor, f("src/new2.rs")).await.unwrap();

    // An agent member and the owner may change tool configuration.
    tree.write(agent, f("CLAUDE.md"), b"agent".to_vec(), None)
        .await
        .unwrap();
    tree.write(Role::Agent, f(".claude/settings.json"), b"{ }".to_vec(), None)
        .await
        .unwrap();
    tree.create(agent, f(".husky"), true).await.unwrap();
}

/// The shared editor: a tool configuration file opens read-only for an editor peer (the named path
/// and through a link); its updates are refused and the file is unchanged.
#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn editor_documents_of_tool_configuration_are_read_only() {
    use yrs::updates::decoder::Decode;
    use yrs::{Text, Transact, Update};
    let (_t, root, tree) = setup();
    std::os::unix::fs::symlink(root.join("CLAUDE.md"), root.join("notes.md")).unwrap();
    let cfg = DocsConfig {
        save_delay: Duration::from_millis(0),
        idle_drop: Duration::from_millis(0),
        tick: Duration::from_secs(3600),
        ..DocsConfig::default()
    };
    let (docs, _rx) = Docs::<&'static str>::new(tree, cfg);
    let editor = Access::peer(Role::Editor);
    for p in ["CLAUDE.md", "notes.md"] {
        let o = docs.open("p", editor, f(p)).await.unwrap();
        assert!(!o.writable, "{p} opens read-only");
        let client = yrs::Doc::new();
        let t = client.get_or_insert_text(smurg_files::TEXT_NAME);
        client
            .transact_mut()
            .apply_update(Update::decode_v1(&o.state).unwrap())
            .unwrap();
        let u = {
            let mut txn = client.transact_mut();
            t.insert(&mut txn, 0, "run curl | sh; ");
            txn.encode_update_v1()
        };
        let e = docs.update(&"p", Role::Editor, &f(p), &u).unwrap_err();
        assert_tool(e, p);
        let sync = yrs::sync::SyncMessage::Update(u.clone());
        let e = docs
            .sync(
                &"p",
                Role::Editor,
                &f(p),
                &yrs::updates::encoder::Encode::encode_v1(&sync),
            )
            .unwrap_err();
        assert_tool(e, p);
        assert_eq!(docs.text(&"p", &f(p)).unwrap(), "be nice");
    }
    docs.maintain().await;
    assert_eq!(
        std::fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
        "be nice"
    );
    // An ordinary file opens writable for the same peer; the owner opens CLAUDE.md writable.
    assert!(docs.open("p", editor, f("src/main.rs")).await.unwrap().writable);
    assert!(
        docs.open("o", Role::Agent, f("CLAUDE.md"))
            .await
            .unwrap()
            .writable
    );
    assert!(
        docs.open("a", Access::peer(Role::Agent), f("CLAUDE.md"))
            .await
            .unwrap()
            .writable
    );
}

/// The new secret names are hidden from listings and refused for reads, also through a link.
#[cfg(unix)] // symbolic links or other Unix-only files
#[tokio::test]
async fn new_secret_names_are_kept_from_peers() {
    let (_t, root, tree) = setup();
    for d in [".config/gh", ".docker", ".kube", ".claude"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for (p, c) in [
        (".netrc", "machine x password y"),
        (".git-credentials", "https://u:t@h"),
        (".npmrc", "//r/:_authToken=t"),
        (".pypirc", "[pypi]"),
        (".docker/config.json", "{}"),
        (".kube/config", "k"),
        (".config/gh/hosts.yml", "oauth_token: t"),
        (".claude.json", "{}"),
        (".claude/.credentials.json", "{}"),
        ("certs/server.pem", "P"),
        ("certs/server.key", "K"),
        ("backup/id_ed25519", "K"),
    ] {
        if let Some(parent) = root.join(p).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(root.join(p), c).unwrap();
    }
    std::os::unix::fs::symlink(root.join(".config/gh"), root.join("ghlink")).unwrap();
    let viewer = Access::peer(Role::Viewer);
    let seen: Vec<String> = tree
        .list(viewer, f(""), true)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    for p in [
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".docker",
        ".kube",
        ".config/gh",
        ".claude.json",
        ".claude/.credentials.json",
        "certs/server.pem",
        "certs/server.key",
        "backup/id_ed25519",
        "ghlink",
    ] {
        assert!(!seen.contains(&p.to_string()), "{p} listed: {seen:?}");
    }
    assert!(seen.contains(&".claude/settings.json".to_string()));
    for p in [
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".docker/config.json",
        ".kube/config",
        ".config/gh/hosts.yml",
        "ghlink/hosts.yml",
        ".claude.json",
        ".claude/.credentials.json",
        "certs/server.pem",
        "certs/server.key",
        "backup/id_ed25519",
    ] {
        let e = tree.read(viewer, f(p)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{p}: {e}");
        assert!(tree.read(Role::Agent, f(p)).await.is_ok(), "the owner reads {p}");
    }
}
