//! Talks to a running daemon through the shell's own bridge, without a window:
//!
//!     SMURG_HOME=<state dir> cargo run --example probe [op] [params-json]
//!
//! Connects (it never starts a daemon), prints the connection state, the answer to `op` (default `status`) and
//! any events that arrive within a second after a `subscribe`.
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use smurg_desktop::supervisor::{ConnectionState, Paths, Starter, Supervisor, state_dir};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let op = args.first().cloned().unwrap_or_else(|| "status".into());
    let params: Value = args
        .get(1)
        .map_or(json!({}), |p| serde_json::from_str(p).unwrap_or(json!({})));
    let Some(dir) = state_dir() else {
        eprintln!("no state directory (set SMURG_HOME)");
        std::process::exit(2);
    };
    let sup = Supervisor::new();
    let starter: Starter = Arc::new(|| Err("the probe never starts a daemon".into()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ConnectionState>();
    tokio::spawn(sup.clone().run(
        Paths::in_state_dir(&dir),
        starter,
        Arc::new(|event| println!("event: {event}")),
        Arc::new(move |s| drop(tx.send(s))),
    ));
    loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Some(ConnectionState::Connected)) => break,
            Ok(Some(state)) => println!("state: {state:?}"),
            _ => {
                eprintln!("not connected within 5 s");
                std::process::exit(1);
            }
        }
    }
    println!("state: Connected");
    for (op, params) in [
        (
            "subscribe".to_string(),
            json!({"topics": ["sessions", "roster", "inbox"]}),
        ),
        (op, params),
    ] {
        match sup.request(&op, params, None, None).await {
            Ok(result) => println!("{op}: ok {result}"),
            Err(error) => println!("{op}: error {}: {}", error.code, error.message),
        }
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
}
