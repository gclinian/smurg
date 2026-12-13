//! Keeps one connection to the daemon up: finds the state directory, connects to `run/daemon.sock` with the
//! token from `run/owner.token`, starts `smurg daemon` when nothing answers, and reconnects with backoff when
//! the daemon goes away. Every change is reported as a [`ConnectionState`].
//!
//! Only a smurg 0.8 or later is ever started: each candidate executable is asked `<smurg> version` first, and
//! a legacy smurg (0.7 and older, a different program with the same name) is refused
//! ([`ConnectionState::NoSmurg`]).

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::Value;

use crate::bridge::{Connection, EventSink, IdSource};
use crate::login_env::{self, Var};
use crate::os;
use crate::protocol::ErrorBody;
use crate::update::parse_version;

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
    /// No daemon answers and no smurg 0.8 or later was found to start one (none at all, or only legacy
    /// versions, listed in `rejected`). The shell keeps looking with backoff.
    NoSmurg {
        message: String,
        rejected: Vec<Rejected>,
    },
}

/// A `smurg` executable the shell would not start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rejected {
    pub path: String,
    /// The first line `<path> version` printed, or why it could not be asked.
    pub version: String,
}

/// The first smurg this app works with: 0.8.0 replaced the legacy smurg (0.7 and older, another program of
/// the same name). Later releases keep the local API compatible; what a newer or older daemon lacks, the
/// webview learns from its `status` (`api`).
const FIRST_SUPPORTED: (u64, u64, u64) = (0, 8, 0);
/// How long `<smurg> version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// True for `X.Y.Z` from 0.8.0 on (a suffix such as `-rc.1` is allowed).
pub fn is_supported_version(version: &str) -> bool {
    parse_version(version).is_some_and(|v| v >= FIRST_SUPPORTED)
}

/// The version in a `smurg <version> ...` line.
fn parse_version_line(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    (words.next()? == "smurg").then_some(())?;
    words.next()
}

/// Runs `<smurg> version` (stdin null, with a timeout) and returns its first output line, or why it failed.
pub fn ask_version(smurg: &Path) -> Result<String, String> {
    let mut command = Command::new(smurg);
    command
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    os::own_group(&mut command);
    // ETXTBSY: another thread of this process forked while the file was open for writing (seen when a file was
    // just written, as in tests); the next try works.
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("could not run it: {e}")),
        }
    };
    let deadline = Instant::now() + VERSION_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                // Our own child, by its handle.
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`version` did not answer within {} s",
                    VERSION_TIMEOUT.as_secs()
                ));
            }
            Err(e) => return Err(format!("could not wait for it: {e}")),
        }
    };
    let read = |pipe: Option<&mut dyn Read>| {
        let mut text = String::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(64 * 1024).read_to_string(&mut text);
        }
        text.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    };
    let out = read(child.stdout.as_mut().map(|p| p as &mut dyn Read));
    let err = read(child.stderr.as_mut().map(|p| p as &mut dyn Read));
    match (status.success(), out, err) {
        (true, Some(line), _) => Ok(line),
        (true, None, _) => Err("`version` printed nothing".into()),
        (false, Some(line), _) | (false, None, Some(line)) => {
            Err(format!("`version` failed ({status}): {line}"))
        }
        (false, None, None) => Err(format!("`version` failed ({status})")),
    }
}

/// Asks one candidate; `Err` is what the [`Rejected`] entry says.
pub fn check_smurg(smurg: &Path) -> Result<(), String> {
    let line = ask_version(smurg)?;
    match parse_version_line(&line) {
        Some(version) if is_supported_version(version) => Ok(()),
        _ => Err(line),
    }
}

/// The state directory (DESIGN.md section 11): `$SMURG_HOME`, else `~/.smurg/node` (on Windows
/// `%USERPROFILE%\.smurg\node`, as the daemon finds it).
pub fn state_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("SMURG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    os::home_dir().map(|home| home.join(".smurg").join("node"))
}

/// The `smurg` executable to start: `$SMURG_BIN` (development; when it is not 0.8 or later nothing else is
/// tried), else next to this app's binary (the bundled sidecar), else the first smurg 0.8 or later on `PATH`. Every candidate is asked
/// for its version; `Err` lists the ones refused (empty when there was none at all).
pub fn find_smurg() -> Result<PathBuf, Vec<Rejected>> {
    find_smurg_with(std::env::var_os("PATH"), &mut check_smurg)
}

/// [`find_smurg`] with the `PATH` to search and its own check of a candidate.
fn find_smurg_with(
    path: Option<OsString>,
    check: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<PathBuf, Vec<Rejected>> {
    let explicit = std::env::var_os("SMURG_BIN")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(os::SMURG_FILE)));
    find_smurg_in(explicit, beside, path, check)
}

/// [`find_smurg`] with its inputs given (tests).
pub fn find_smurg_in(
    explicit: Option<PathBuf>,
    beside: Option<PathBuf>,
    path: Option<OsString>,
    check: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<PathBuf, Vec<Rejected>> {
    let mut rejected = Vec::new();
    let mut consider = |candidate: PathBuf, rejected: &mut Vec<Rejected>| match check(&candidate) {
        Ok(()) => Some(candidate),
        Err(version) => {
            rejected.push(Rejected {
                path: candidate.display().to_string(),
                version,
            });
            None
        }
    };
    if let Some(bin) = explicit {
        return consider(bin, &mut rejected).ok_or(rejected);
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    let on_path = path
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(os::SMURG_FILE));
    for candidate in beside.into_iter().chain(on_path) {
        if !candidate.is_file() {
            continue;
        }
        let real = candidate.canonicalize().unwrap_or_else(|_| candidate.clone());
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        if let Some(found) = consider(candidate, &mut rejected) {
            return Ok(found);
        }
    }
    Err(rejected)
}

/// The English sentence of a [`ConnectionState::NoSmurg`].
pub fn no_smurg_message(rejected: &[Rejected]) -> String {
    let mut message = String::from("smurg 0.8 or later was not found next to the app or on PATH");
    for r in rejected {
        let what = match parse_version_line(&r.version) {
            Some(version) => format!("smurg {version}"),
            None => format!("not usable ({})", r.version),
        };
        message.push_str(&format!("; {} is {what}", r.path));
    }
    message
}

/// Starts `smurg daemon` detached from the app (its own process group, no stdio, on Windows no console window;
/// [`os::spawn_background`]), so closing the app does not stop it. The child is reaped by a thread; the app
/// never signals it. `additions` are set on top of the app's own environment ([`crate::login_env`]).
pub fn spawn_daemon(smurg: &Path, additions: &[Var]) -> std::io::Result<()> {
    let mut command = Command::new(smurg);
    command
        .arg("daemon")
        .envs(additions.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = os::spawn_background(&mut command)?;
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

/// Why a [`Starter`] did not start a daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartFailure {
    /// No smurg 0.8 or later (reported as [`ConnectionState::NoSmurg`]).
    NoSmurg(Vec<Rejected>),
    /// A smurg was found but could not be started.
    Failed(String),
}

impl From<String> for StartFailure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for StartFailure {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// How the supervisor starts a daemon; tests replace it. It may block (it runs `smurg version`); the supervisor
/// calls it on a blocking thread.
pub type Starter = Arc<dyn Fn() -> Result<(), StartFailure> + Send + Sync>;

/// Finds a smurg 0.8 or later ([`find_smurg`]) and starts `smurg daemon` with it, in the environment of the
/// person's login shell on Unix ([`crate::login_env`], asked once: the first start may wait for the shell's
/// start-up files). A
/// candidate refused once is not asked again while its file is unchanged (the search repeats while the app waits
/// for an install).
pub fn default_starter() -> Starter {
    let login: Arc<OnceLock<Vec<Var>>> = Arc::new(OnceLock::new());
    type Seen = HashMap<PathBuf, (Option<SystemTime>, u64, String)>;
    let refused: Arc<Mutex<Seen>> = Arc::new(Mutex::new(HashMap::new()));
    Arc::new(move || {
        let stamp = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.modified().ok(), m.len()));
        let mut check = |candidate: &Path| {
            let key = candidate.to_path_buf();
            let now = stamp(candidate);
            if let (Some((modified, len)), Some((was_modified, was_len, answer))) =
                (now, lock(&refused).get(&key))
                && (modified, len) == (*was_modified, *was_len)
            {
                return Err(answer.clone());
            }
            let result = check_smurg(candidate);
            match (&result, now) {
                (Err(answer), Some((modified, len))) => {
                    lock(&refused).insert(key, (modified, len, answer.clone()));
                }
                _ => {
                    lock(&refused).remove(&key);
                }
            }
            result
        };
        let additions = login.get_or_init(login_env::daemon_additions);
        let path = login_env::value_with(additions, "PATH");
        let smurg = find_smurg_with(path, &mut check).map_err(StartFailure::NoSmurg)?;
        spawn_daemon(&smurg, additions)
            .map_err(|e| StartFailure::Failed(format!("could not start {}: {e}", smurg.display())))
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
/// While no smurg 0.8 or later is found, the search repeats at this backoff (doubling up to the max).
const SEARCH_BACKOFF_START: Duration = Duration::from_secs(1);
const SEARCH_BACKOFF_MAX: Duration = Duration::from_secs(10);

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
    /// task ids derive from it); otherwise the shell makes a new one. `via` is another computer of the owner's
    /// account that is to run the request.
    pub async fn request(
        &self,
        op: &str,
        params: Value,
        id: Option<Value>,
        via: Option<&str>,
    ) -> Result<Value, ErrorBody> {
        let connection = lock(&self.current).clone();
        let Some(connection) = connection.filter(|c| c.is_open()) else {
            return Err(ErrorBody::new(
                "daemon_not_running",
                "not connected to the smurg daemon",
            ));
        };
        let id = id.unwrap_or_else(|| self.ids.next());
        connection.request(id, op, params, via).await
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
        let mut search_backoff = SEARCH_BACKOFF_START;
        let mut started_at: Option<Instant> = None;
        // While no smurg is found, stay in `NoSmurg` (no flicker through `Connecting` on every retry).
        let no_smurg = |s: &Self| matches!(*lock(&s.state), ConnectionState::NoSmurg { .. });
        loop {
            if !no_smurg(&self) {
                set(ConnectionState::Connecting);
            }
            match self.connect_once(&paths, sink.clone()).await {
                Ok(connection) => {
                    *lock(&self.current) = Some(connection.clone());
                    set(ConnectionState::Connected);
                    backoff = BACKOFF_START;
                    search_backoff = SEARCH_BACKOFF_START;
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
                    // read next time), or it is a legacy daemon: never start a second daemon for this.
                    set(ConnectionState::Disconnected {
                        retry_in_ms: backoff.as_millis() as u64,
                        message,
                    });
                }
                Err(Failure::NoDaemon(message)) => {
                    let may_start = started_at.is_none_or(|t| t.elapsed() >= RESTART_GAP);
                    if may_start {
                        if !no_smurg(&self) {
                            set(ConnectionState::StartingDaemon);
                        }
                        let start = starter.clone();
                        let started =
                            tokio::task::spawn_blocking(move || start())
                                .await
                                .unwrap_or_else(|e| {
                                    Err(StartFailure::Failed(format!("the starter failed: {e}")))
                                });
                        match started {
                            Ok(()) => {
                                started_at = Some(Instant::now());
                                search_backoff = SEARCH_BACKOFF_START;
                                set(ConnectionState::StartingDaemon);
                                if wait_for_socket(&paths.socket, START_WAIT).await {
                                    continue;
                                }
                                set(ConnectionState::Disconnected {
                                    retry_in_ms: backoff.as_millis() as u64,
                                    message: "started smurg daemon, but its socket did not appear".into(),
                                });
                            }
                            Err(StartFailure::NoSmurg(rejected)) => {
                                // Nothing was started: search again soon (the user may install it now).
                                set(ConnectionState::NoSmurg {
                                    message: no_smurg_message(&rejected),
                                    rejected,
                                });
                                tokio::time::sleep(search_backoff).await;
                                search_backoff = (search_backoff * 2).min(SEARCH_BACKOFF_MAX);
                                continue;
                            }
                            Err(StartFailure::Failed(error)) => {
                                started_at = Some(Instant::now());
                                set(ConnectionState::Disconnected {
                                    retry_in_ms: backoff.as_millis() as u64,
                                    message: error,
                                });
                            }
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
            connection.request(self.ids.next(), "status", Value::Null, None),
        )
        .await
        {
            // A daemon that says it is another smurg release (a legacy one on the same path) is not used.
            Ok(Ok(status)) => match status.get("version").and_then(Value::as_str) {
                Some(version) if !is_supported_version(version) => Err(Failure::Refused(format!(
                    "the daemon at {} is smurg {version}, not 0.8 or later: stop it and start a newer smurg",
                    paths.socket.display()
                ))),
                _ => Ok(connection),
            },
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
        if crate::local::answers(socket).await {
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
    use crate::local::testing::{Listener, TestDir};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::mpsc;

    /// A fake daemon that answers every request with `{ok: true, result: {"echo": op}}` and, after a
    /// `subscribe`, sends one event. Sending `true` on `stop` closes the listener and every connection.
    async fn fake_daemon(listener: Listener, token: &'static str, stop: tokio::sync::watch::Receiver<bool>) {
        fake_daemon_version(listener, token, None, stop).await;
    }

    /// [`fake_daemon`] whose `status` also says `version` when one is given.
    async fn fake_daemon_version(
        listener: Listener,
        token: &'static str,
        version: Option<&'static str>,
        stop: tokio::sync::watch::Receiver<bool>,
    ) {
        loop {
            let mut stop_accept = stop.clone();
            let accepted = tokio::select! {
                a = listener.accept() => a,
                _ = stop_accept.wait_for(|s| *s) => return,
            };
            let Ok((read, mut write)) = accepted else { return };
            let mut stop_conn = stop.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(read).lines();
                loop {
                    let line = tokio::select! {
                        l = lines.next_line() => l,
                        _ = stop_conn.wait_for(|s| *s) => return,
                    };
                    let Ok(Some(line)) = line else { return };
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let reply = if req["auth"]["owner"] == token {
                        let mut result = json!({"echo": req["op"], "token": token});
                        if let (Some(v), true) = (version, req["op"] == "status") {
                            result["version"] = json!(v);
                        }
                        json!({"id": req["id"], "ok": true, "result": result})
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

    /// A test's state folder (with `run/`), removed when the test ends (also when it fails).
    fn dir(name: &str) -> TestDir {
        TestDir::new(&format!("sup-{name}"))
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
            let listener = Listener::bind(&socket).map_err(|e| e.to_string())?;
            let (_keep, stop) = tokio::sync::watch::channel(false);
            std::mem::forget(_keep);
            tokio::spawn(fake_daemon(listener, "tok", stop));
            Ok(())
        });
        let (etx, mut erx) = mpsc::unbounded_channel();
        let (stx, mut srx) = mpsc::unbounded_channel();
        let sup = Supervisor::new();
        assert_eq!(
            sup.request("status", json!({}), None, None)
                .await
                .map_err(|e| e.code),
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
            sup.request("members", json!({}), None, None).await,
            Ok(json!({"echo": "members", "token": "tok"}))
        );
        assert_eq!(
            sup.request(
                "subscribe",
                json!({"topics": ["sessions"]}),
                Some(json!("ui-7")),
                None
            )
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
        tokio::spawn(fake_daemon(Listener::bind(&paths.socket).unwrap(), "one", stop));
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
            sup.request("status", json!({}), None, None).await,
            Ok(json!({"echo": "status", "token": "one"}))
        );

        // The daemon stops; the shell notices and reports it.
        stop_one.send(true).unwrap();
        std::fs::remove_file(&socket).unwrap();
        while !matches!(next().await, ConnectionState::Disconnected { .. }) {}
        assert_eq!(
            sup.request("status", json!({}), None, None)
                .await
                .map_err(|e| e.code),
            Err("daemon_not_running".into())
        );

        // A new daemon with a new token on the same path: the shell reads the new token and is back.
        std::fs::write(&token, "two").unwrap();
        let (_stop_two, stop) = tokio::sync::watch::channel(false);
        tokio::spawn(fake_daemon(Listener::bind(&socket).unwrap(), "two", stop));
        while next().await != ConnectionState::Connected {}
        assert_eq!(
            sup.request("status", json!({}), None, None).await,
            Ok(json!({"echo": "status", "token": "two"}))
        );
    }

    /// A fake `smurg` executable: a shell script that prints `output` for `version` (and exits with `code`).
    #[cfg(unix)]
    fn fake_smurg(dir: &Path, output: &str, code: i32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("smurg");
        std::fs::write(
            &path,
            format!("#!/bin/sh\n[ \"$1\" = version ] || exit 9\nprintf '%s\\n' '{output}'\nexit {code}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    const V07: &str = "smurg 0.7.0 (protocol v6, daemon 0.7.0, node 22.23.4)";
    const V08: &str = "smurg 0.8.0 (protocol 8)";

    #[test]
    fn versions() {
        assert!(is_supported_version("0.8.0"));
        assert!(is_supported_version("0.8.12-rc.1"));
        assert!(is_supported_version("0.9.2"));
        assert!(is_supported_version("0.10.0"));
        assert!(is_supported_version(crate::update::APP_VERSION));
        assert!(!is_supported_version("0.7.0"));
        assert!(!is_supported_version("0.7.99"));
        assert!(!is_supported_version("0.8."));
        assert!(!is_supported_version("0.8"));
        assert!(!is_supported_version("garbage"));
        assert_eq!(parse_version_line(V08), Some("0.8.0"));
        assert_eq!(parse_version_line(V07), Some("0.7.0"));
        assert_eq!(parse_version_line("smurgle 0.8.0"), None);
    }

    #[cfg(unix)]
    #[test]
    fn asks_each_executable_for_its_version() {
        let dir = dir("ask");
        let old = fake_smurg(&dir.join("old"), V07, 0);
        let new = fake_smurg(&dir.join("new"), V08, 0);
        let broken = fake_smurg(&dir.join("broken"), "boom", 3);
        assert_eq!(check_smurg(&new), Ok(()));
        assert_eq!(check_smurg(&old), Err(V07.into()));
        let error = check_smurg(&broken).unwrap_err();
        assert!(error.contains("boom") && error.contains("failed"), "{error}");
        let error = check_smurg(&dir.join("missing")).unwrap_err();
        assert!(error.starts_with("could not run it"), "{error}");
    }

    /// A stand-in for a `smurg` file on every system: the file holds the line its `version` would print, and
    /// [`check_by_content`] reads it instead of running it.
    fn smurg_file(dir: &Path, line: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(os::SMURG_FILE);
        std::fs::write(&path, line).unwrap();
        path
    }

    /// [`check_smurg`] for [`smurg_file`]s.
    fn check_by_content(path: &Path) -> Result<(), String> {
        let line = std::fs::read_to_string(path).map_err(|e| format!("could not run it: {e}"))?;
        match parse_version_line(&line) {
            Some(version) if is_supported_version(version) => Ok(()),
            _ => Err(line),
        }
    }

    #[test]
    fn the_path_search_skips_other_versions() {
        let dir = dir("path");
        let old = smurg_file(&dir.join("a"), V07);
        let new = smurg_file(&dir.join("b"), V08);
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        let path = |dirs: &[&str]| Some(std::env::join_paths(dirs.iter().map(|d| dir.join(d))).unwrap());
        let find = |explicit: Option<PathBuf>, beside: Option<PathBuf>, path| {
            find_smurg_in(explicit, beside, path, &mut check_by_content)
        };

        // 0.7 first on PATH, 0.8 after it: the 0.8 one.
        assert_eq!(find(None, None, path(&["empty", "a", "b"])), Ok(new.clone()));
        // Only 0.7: refused, nothing found.
        let rejected = vec![Rejected {
            path: old.display().to_string(),
            version: V07.into(),
        }];
        assert_eq!(find(None, None, path(&["a"])), Err(rejected.clone()));
        // Nothing at all.
        assert_eq!(find(None, None, path(&["empty"])), Err(vec![]));
        assert_eq!(find(None, None, None), Err(vec![]));
        // The same file twice on PATH is asked once.
        assert_eq!(find(None, None, path(&["a", "a"])), Err(rejected.clone()));
        // Beside the app first, and a 0.7 beside the app falls through to PATH.
        let beside = smurg_file(&dir.join("app"), V08);
        assert_eq!(find(None, Some(beside.clone()), path(&["b"])), Ok(beside));
        assert_eq!(find(None, Some(old.clone()), path(&["b"])), Ok(new.clone()));
        // $SMURG_BIN is used alone: a wrong one is refused, PATH is not tried.
        assert_eq!(find(Some(new.clone()), None, path(&["a"])), Ok(new.clone()));
        assert_eq!(find(Some(old.clone()), None, path(&["b"])), Err(rejected));
    }

    #[test]
    fn no_smurg_on_the_wire() {
        let rejected = vec![Rejected {
            path: "/home/x/.local/bin/smurg".into(),
            version: V07.into(),
        }];
        let state = ConnectionState::NoSmurg {
            message: no_smurg_message(&rejected),
            rejected,
        };
        assert_eq!(
            serde_json::to_value(&state).unwrap(),
            json!({
                "state": "no_smurg",
                "message": "smurg 0.8 or later was not found next to the app or on PATH; /home/x/.local/bin/smurg is smurg 0.7.0",
                "rejected": [{"path": "/home/x/.local/bin/smurg", "version": V07}],
            })
        );
        assert_eq!(
            no_smurg_message(&[]),
            "smurg 0.8 or later was not found next to the app or on PATH"
        );
        assert_eq!(
            no_smurg_message(&[Rejected {
                path: "/x/smurg".into(),
                version: "`version` printed nothing".into()
            }]),
            "smurg 0.8 or later was not found next to the app or on PATH; /x/smurg is not usable (`version` printed nothing)"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waits_in_no_smurg_until_one_is_installed() {
        let dir = dir("nosmurg");
        let paths = Paths::in_state_dir(&dir);
        let socket = paths.socket.clone();
        let token_path = paths.token.clone();
        let tries = Arc::new(AtomicUsize::new(0));
        let tries2 = tries.clone();
        let rejected = vec![Rejected {
            path: "/old/smurg".into(),
            version: V07.into(),
        }];
        let rejected2 = rejected.clone();
        // Two searches find only a 0.7; the third finds a 0.8 and its daemon comes up.
        let starter: Starter = Arc::new(move || {
            if tries2.fetch_add(1, Ordering::SeqCst) < 2 {
                return Err(StartFailure::NoSmurg(rejected2.clone()));
            }
            std::fs::write(&token_path, "tok\n").map_err(|e| e.to_string())?;
            let listener = Listener::bind(&socket).map_err(|e| e.to_string())?;
            let (keep, stop) = tokio::sync::watch::channel(false);
            std::mem::forget(keep);
            tokio::runtime::Handle::current().spawn(fake_daemon(listener, "tok", stop));
            Ok(())
        });
        let (stx, mut srx) = mpsc::unbounded_channel();
        let sup = Supervisor::new();
        tokio::spawn(sup.clone().run(
            paths,
            starter,
            Arc::new(|_| {}),
            Arc::new(move |s| drop(stx.send(s))),
        ));
        let mut seen = vec![];
        loop {
            let state = tokio::time::timeout(Duration::from_secs(15), srx.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(state, ConnectionState::NoSmurg { .. }) {
                assert_eq!(sup.state(), state, "connection_state returns it too");
            }
            seen.push(state.clone());
            if state == ConnectionState::Connected {
                break;
            }
        }
        let no_smurg = ConnectionState::NoSmurg {
            message: no_smurg_message(&rejected),
            rejected,
        };
        assert_eq!(tries.load(Ordering::SeqCst), 3);
        // Reported once, with no flicker through Connecting while the search repeats.
        assert_eq!(
            seen,
            vec![
                ConnectionState::StartingDaemon,
                no_smurg,
                ConnectionState::StartingDaemon,
                ConnectionState::Connecting,
                ConnectionState::Connected,
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refuses_a_running_daemon_of_another_version() {
        let dir = dir("olddaemon");
        let paths = Paths::in_state_dir(&dir);
        std::fs::write(&paths.token, "tok").unwrap();
        let (_keep, stop) = tokio::sync::watch::channel(false);
        tokio::spawn(fake_daemon_version(
            Listener::bind(&paths.socket).unwrap(),
            "tok",
            Some("0.7.0"),
            stop,
        ));
        let starts = Arc::new(AtomicUsize::new(0));
        let starts2 = starts.clone();
        let starter: Starter = Arc::new(move || {
            starts2.fetch_add(1, Ordering::SeqCst);
            Err("not in this test".into())
        });
        let (stx, mut srx) = mpsc::unbounded_channel();
        let sup = Supervisor::new();
        tokio::spawn(sup.clone().run(
            paths,
            starter,
            Arc::new(|_| {}),
            Arc::new(move |s| drop(stx.send(s))),
        ));
        loop {
            let state = tokio::time::timeout(Duration::from_secs(10), srx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_ne!(state, ConnectionState::Connected);
            if let ConnectionState::Disconnected { message, .. } = state {
                assert!(message.contains("is smurg 0.7.0, not 0.8"), "{message}");
                break;
            }
        }
        assert_eq!(starts.load(Ordering::SeqCst), 0, "no second daemon is started");
    }
}
