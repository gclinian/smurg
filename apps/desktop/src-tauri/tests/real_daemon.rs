//! The shell against the real daemon, without a window: the `smurg` executable named by
//! `SMURG_DESKTOP_TEST_SMURG` (a build of `smurg-cli` from this repository) is asked its version the way the
//! shell asks it, started as `smurg daemon` the way the shell starts it, in a fresh state folder, and the
//! shell's supervisor connects to it (on Windows: the address file, the port and the handshake), asks
//! `status`, subscribes, and stops it.
//!
//! CI runs it on Linux and Windows after building smurg (.github/workflows/ci.yml, job "Tauri shell").
//! Without the variable the test says so and passes: a plain `cargo test` of the shell builds no smurg. CI also
//! sets `SMURG_DESKTOP_REQUIRE_REAL_DAEMON=1`, which makes a missing variable fail the test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use smurg_desktop::supervisor::{
    ConnectionState, Paths, StartFailure, Starter, Supervisor, check_smurg, spawn_daemon,
};

/// A fresh state folder, removed when the test ends.
struct StateDir(PathBuf);

impl Drop for StateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn next_state(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ConnectionState>) -> ConnectionState {
    tokio::time::timeout(Duration::from_secs(60), rx.recv())
        .await
        .expect("a connection state within 60 s")
        .expect("the supervisor runs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_starts_the_real_daemon_and_talks_to_it() {
    let Some(smurg) = std::env::var_os("SMURG_DESKTOP_TEST_SMURG").filter(|v| !v.is_empty()) else {
        // CI sets SMURG_DESKTOP_REQUIRE_REAL_DAEMON, so that a lost variable cannot pass there unseen.
        assert!(
            std::env::var_os("SMURG_DESKTOP_REQUIRE_REAL_DAEMON").is_none(),
            "SMURG_DESKTOP_TEST_SMURG is not set, and this run requires the test against the real daemon"
        );
        eprintln!("SMURG_DESKTOP_TEST_SMURG is not set: the shell is not tried against a real daemon");
        return;
    };
    let smurg = PathBuf::from(smurg);
    assert!(smurg.is_file(), "{} is not a file", smurg.display());

    // The version check the shell runs on every candidate (no console window on Windows).
    check_smurg(&smurg).unwrap_or_else(|line| panic!("the shell refuses {}: {line}", smurg.display()));

    let dir = std::env::temp_dir().join(format!("smurg-desktop-real-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = StateDir(dir);
    // The daemon gets the test's environment and these on top, as the app's daemon gets the app's; no
    // agent program is found under these names.
    let additions: Vec<(OsString, OsString)> = vec![
        ("SMURG_HOME".into(), dir.0.clone().into_os_string()),
        ("SMURG_CLAUDE_BIN".into(), "smurg-test-no-such-claude".into()),
        ("SMURG_CODEX_BIN".into(), "smurg-test-no-such-codex".into()),
        ("SMURG_AGY_BIN".into(), "smurg-test-no-such-agy".into()),
    ];
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = starts.clone();
    let program = smurg.clone();
    let starter: Starter = Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        spawn_daemon(&program, &additions).map_err(|e| StartFailure::Failed(e.to_string()))
    });

    let (stx, mut states) = tokio::sync::mpsc::unbounded_channel();
    let sup = Supervisor::new();
    let runner = tokio::spawn(sup.clone().run(
        Paths::in_state_dir(&dir.0),
        starter,
        Arc::new(|_: Value| {}),
        Arc::new(move |state| drop(stx.send(state))),
    ));

    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "not connected within 90 s: {seen:?}"
        );
        let state = next_state(&mut states).await;
        seen.push(state.clone());
        match state {
            ConnectionState::Connected => break,
            ConnectionState::NoSmurg { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(seen.contains(&ConnectionState::StartingDaemon), "{seen:?}");
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);

    let status = sup.request("status", json!({}), None, None).await.unwrap();
    assert_eq!(
        status["version"].as_str(),
        Some(smurg_desktop::update::APP_VERSION),
        "the daemon and the app of one checkout have one version: {status}"
    );

    // A subscription is taken (its events need something to happen: none are waited for here).
    sup.request("subscribe", json!({"topics": ["sessions", "roster"]}), None, None)
        .await
        .unwrap();

    // The owner stops the daemon; the shell sees the connection go.
    match sup.request("stop", json!({}), None, None).await {
        Ok(_) => {}
        Err(e) if e.code == "unavailable" => {}
        Err(e) => panic!("stop: {}: {}", e.code, e.message),
    }
    loop {
        if let ConnectionState::Disconnected { .. } = next_state(&mut states).await {
            break;
        }
    }
    runner.abort();
    // Give the daemon a moment to let go of its files before the folder is removed.
    tokio::time::sleep(Duration::from_millis(500)).await;
}
