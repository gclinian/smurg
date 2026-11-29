//! Keeps one connection to the daemon up: finds the state directory, connects to `run/daemon.sock` with the
//! token from `run/owner.token`, starts `smurg daemon` when nothing answers, and reconnects with backoff when
//! the daemon goes away. Every change is reported as a [`ConnectionState`].

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::bridge::{Connection, EventSink, IdSource};
use crate::protocol::ErrorBody;

/// What the webview is told about the daemon connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionState {
    /// Trying to connect.
    Connecting,
    /// No daemon answered; the shell started `smurg daemon` and waits for its socket.
    StartingDaemon,
    /// Connected and the owner token was accepted.
    Connected,
    /// Not connected; the next try is in `retry_in_ms`.
    Disconnected { retry_in_ms: u64, message: String },
}

/// The state directory (DESIGN.md section 11): `$SMURG_HOME`, else `~/.smurg/node`.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("SMURG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".smurg").join("node"))
}

/// The `smurg` executable: `$SMURG_BIN` (development), else next to this app's binary, else on `PATH`.
pub fn find_smurg() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("SMURG_BIN").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(bin));
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("smurg")));
    if let Some(path) = beside.filter(|p| p.is_file()) {
        return Some(path);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("smurg"))
        .find(|p| p.is_file())
}

/// Starts `smurg daemon` detached from the app (its own process group, no stdio), so closing the app does not
/// stop it. The child is reaped by a thread; the app never signals it.
fn spawn_daemon(smurg: &Path) -> std::io::Result<()> {
    let mut command = Command::new(smurg);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub struct Paths {
    pub socket: PathBuf,
    pub token: PathBuf,
}

impl Paths {
    pub fn in_state_dir(dir: &Path) -> Self {
        Self {
            socket: dir.join("run").join("daemon.sock"),
            token: dir.join("run").join("owner.token"),
        }
    }
}

/// How the supervisor starts a daemon; tests replace it.
pub type Starter = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

pub fn default_starter() -> Starter {
    Arc::new(|| {
        let smurg = find_smurg().ok_or("no smurg executable next to the app or on PATH")?;
        spawn_daemon(&smurg).map_err(|e| format!("could not start {}: {e}", smurg.display()))
    })
}

pub struct Supervisor {
    current: Mutex<Option<Arc<Connection>>>,
    state: Mutex<ConnectionState>,
    ids: IdSource,
}

const BACKOFF_START: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// How long to wait for the socket of a daemon the shell started.
const START_WAIT: Duration = Duration::from_secs(15);
/// Do not start another daemon sooner than this after the last start.
const RESTART_GAP: Duration = Duration::from_secs(30);

impl Supervisor {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(None),
            state: Mutex::new(ConnectionState::Connecting),
            ids: IdSource::new(),
        })
    }

    pub fn state(&self) -> ConnectionState {
        lock(&self.state).clone()
    }

    /// One request over the current connection. `id` is the webview's own id when it retries a request (mail and
    /// task ids derive from it); otherwise the shell makes a new one.
    pub async fn request(&self, op: &str, params: Value, id: Option<Value>) -> Result<Value, ErrorBody> {
        let connection = lock(&self.current).clone();
        let Some(connection) = connection.filter(|c| c.is_open()) else {
            return Err(ErrorBody::new(
                "daemon_not_running",
                "not connected to the smurg daemon",
            ));
        };
        let id = id.unwrap_or_else(|| self.ids.next());
        connection.request(id, op, params).await
    }

    /// Runs forever: connect, serve, reconnect. `on_state` gets every state change, `sink` every event line.
    pub async fn run(
        self: Arc<Self>,
        paths: Paths,
        starter: Starter,
        sink: EventSink,
        on_state: Arc<dyn Fn(ConnectionState) + Send + Sync>,
    ) {
        let set = |state: ConnectionState| {
            let changed = {
                let mut current = lock(&self.state);
                let changed = *current != state;
                *current = state.clone();
                changed
            };
            if changed {
                on_state(state);
            }
        };
        let mut backoff = BACKOFF_START;
        let mut started_at: Option<Instant> = None;
        loop {
            set(ConnectionState::Connecting);
            match self.connect_once(&paths, sink.clone()).await {
                Ok(connection) => {
                    *lock(&self.current) = Some(connection.clone());
                    set(ConnectionState::Connected);
                    backoff = BACKOFF_START;
                    connection.closed().await;
                    *lock(&self.current) = None;
                    set(ConnectionState::Disconnected {
                        retry_in_ms: BACKOFF_START.as_millis() as u64,
                        message: "the daemon closed the connection".into(),
                    });
                    tokio::time::sleep(BACKOFF_START).await;
                    continue;
                }
                Err(Failure::Refused(message)) => {
                    // A daemon answers but refused the token (it was restarted and wrote a new one, which we
                    // read next time): never start a second daemon for this.
                    set(ConnectionState::Disconnected {
                        retry_in_ms: backoff.as_millis() as u64,
                        message,
                    });
                }
                Err(Failure::NoDaemon(message)) => {
                    let may_start = started_at.is_none_or(|t| t.elapsed() >= RESTART_GAP);
                    if may_start {
                        started_at = Some(Instant::now());
                        set(ConnectionState::StartingDaemon);
                        match starter() {
                            Ok(()) => {
                                if wait_for_socket(&paths.socket, START_WAIT).await {
                                    continue;
                                }
                                set(ConnectionState::Disconnected {
                                    retry_in_ms: backoff.as_millis() as u64,
                                    message: "started smurg daemon, but its socket did not appear".into(),
                                });
                            }
                            Err(error) => set(ConnectionState::Disconnected {
                                retry_in_ms: backoff.as_millis() as u64,
                                message: error,
                            }),
                        }
                    } else {
                        set(ConnectionState::Disconnected {
                            retry_in_ms: backoff.as_millis() as u64,
                            message,
                        });
                    }
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    async fn connect_once(&self, paths: &Paths, sink: EventSink) -> Result<Arc<Connection>, Failure> {
        let token = match tokio::fs::read_to_string(&paths.token).await {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            Ok(_) => return Err(Failure::NoDaemon("the owner token is empty".into())),
            Err(e) => {
                return Err(Failure::NoDaemon(format!(
                    "no owner token ({}): {e}",
                    paths.token.display()
                )));
            }
        };
        let connection = Connection::connect(&paths.socket, token, sink)
            .await
            .map_err(|e| Failure::NoDaemon(format!("no daemon at {}: {e}", paths.socket.display())))?;
        // Prove the token before telling the webview it is connected.
        match tokio::time::timeout(
            Duration::from_secs(5),
            connection.request(self.ids.next(), "status", Value::Null),
        )
        .await
        {
            Ok(Ok(_)) => Ok(connection),
            Ok(Err(e)) => Err(Failure::Refused(format!(
                "the daemon refused: {}: {}",
                e.code, e.message
            ))),
            Err(_) => Err(Failure::Refused(
                "the daemon did not answer `status` within 5 s".into(),
            )),
        }
    }
}

enum Failure {
    NoDaemon(String),
    Refused(String),
}

async fn wait_for_socket(socket: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if tokio::net::UnixStream::connect(socket).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::mpsc;

    /// A fake daemon that answers every request with `{ok: true, result: {"echo": op}}` and, after a
    /// `subscribe`, sends one event. Sending `true` on `stop` closes the listener and every connection.
    async fn fake_daemon(
        listener: UnixListener,
        token: &'static str,
        stop: tokio::sync::watch::Receiver<bool>,
    ) {
        loop {
            let mut stop_accept = stop.clone();
            let accepted = tokio::select! {
                a = listener.accept() => a,
                _ = stop_accept.wait_for(|s| *s) => return,
            };
            let Ok((stream, _)) = accepted else { return };
            let mut stop_conn = stop.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                loop {
                    let line = tokio::select! {
                        l = lines.next_line() => l,
                        _ = stop_conn.wait_for(|s| *s) => return,
                    };
                    let Ok(Some(line)) = line else { return };
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let reply = if req["auth"]["owner"] == token {
                        json!({"id": req["id"], "ok": true, "result": {"echo": req["op"], "token": token}})
                    } else {
                        json!({"id": req["id"], "ok": false, "error": {"code": "unauthorized", "message": "bad token"}})
                    };
                    write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                    if req["op"] == "subscribe" {
                        write
                            .write_all(b"{\"event\":\"sessions\",\"data\":{\"sessions\":[]}}\n")
                            .await
                            .unwrap();
                    }
                }
            });
        }
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("smurg-desktop-sup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("run")).unwrap();
        dir
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn starts_the_daemon_when_none_answers_then_bridges() {
        let dir = dir("start");
        let paths = Paths::in_state_dir(&dir);
        let socket = paths.socket.clone();
        let token_path = paths.token.clone();
        let starts = Arc::new(AtomicUsize::new(0));
        let starts2 = starts.clone();
        // The "daemon" the starter launches: writes its token and binds the socket.
        let starter: Starter = Arc::new(move || {
            starts2.fetch_add(1, Ordering::SeqCst);
            std::fs::write(&token_path, "tok\n").map_err(|e| e.to_string())?;
            let listener = std::os::unix::net::UnixListener::bind(&socket).map_err(|e| e.to_string())?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let listener = UnixListener::from_std(listener).map_err(|e| e.to_string())?;
            let (_keep, stop) = tokio::sync::watch::channel(false);
            std::mem::forget(_keep);
            tokio::spawn(fake_daemon(listener, "tok", stop));
            Ok(())
        });
        let (etx, mut erx) = mpsc::unbounded_channel();
        let (stx, mut srx) = mpsc::unbounded_channel();
        let sup = Supervisor::new();
        assert_eq!(
            sup.request("status", json!({}), None).await.map_err(|e| e.code),
            Err("daemon_not_running".into())
        );
        tokio::spawn(sup.clone().run(
            paths,
            starter,
            Arc::new(move |v| drop(etx.send(v))),
            Arc::new(move |s| drop(stx.send(s))),
        ));
        let mut seen = vec![];
        while let Some(state) = tokio::time::timeout(Duration::from_secs(10), srx.recv())
            .await
            .unwrap()
        {
            seen.push(state.clone());
            if state == ConnectionState::Connected {
                break;
            }
        }
        assert!(seen.contains(&ConnectionState::StartingDaemon), "{seen:?}");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(
            sup.request("members", json!({}), None).await,
            Ok(json!({"echo": "members", "token": "tok"}))
        );
        assert_eq!(
            sup.request("subscribe", json!({"topics": ["sessions"]}), Some(json!("ui-7")))
                .await,
            Ok(json!({"echo": "subscribe", "token": "tok"}))
        );
        let event = tokio::time::timeout(Duration::from_secs(5), erx.recv())
            .await
            .unwrap();
        assert_eq!(
            event,
            Some(json!({"event": "sessions", "data": {"sessions": []}}))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnects_when_the_daemon_restarts_with_a_new_token() {
        let dir = dir("restart");
        let paths = Paths::in_state_dir(&dir);
        std::fs::write(&paths.token, "one").unwrap();
        let (stop_one, stop) = tokio::sync::watch::channel(false);
        tokio::spawn(fake_daemon(
            UnixListener::bind(&paths.socket).unwrap(),
            "one",
            stop,
        ));
        let starter: Starter = Arc::new(|| Err("no daemon is started in this test".into()));
        let (stx, mut srx) = mpsc::unbounded_channel();
        let sup = Supervisor::new();
        let (socket, token) = (paths.socket.clone(), paths.token.clone());
        tokio::spawn(sup.clone().run(
            paths,
            starter,
            Arc::new(|_| {}),
            Arc::new(move |s| drop(stx.send(s))),
        ));
        let mut next = async || {
            tokio::time::timeout(Duration::from_secs(10), srx.recv())
                .await
                .unwrap()
                .unwrap()
        };
        while next().await != ConnectionState::Connected {}
        assert_eq!(
            sup.request("status", json!({}), None).await,
            Ok(json!({"echo": "status", "token": "one"}))
        );

        // The daemon stops; the shell notices and reports it.
        stop_one.send(true).unwrap();
        std::fs::remove_file(&socket).unwrap();
        while !matches!(next().await, ConnectionState::Disconnected { .. }) {}
        assert_eq!(
            sup.request("status", json!({}), None).await.map_err(|e| e.code),
            Err("daemon_not_running".into())
        );

        // A new daemon with a new token on the same path: the shell reads the new token and is back.
        std::fs::write(&token, "two").unwrap();
        let (_stop_two, stop) = tokio::sync::watch::channel(false);
        tokio::spawn(fake_daemon(UnixListener::bind(&socket).unwrap(), "two", stop));
        while next().await != ConnectionState::Connected {}
        assert_eq!(
            sup.request("status", json!({}), None).await,
            Ok(json!({"echo": "status", "token": "two"}))
        );
    }
}
