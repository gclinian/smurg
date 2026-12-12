//! One connection to the daemon's Unix socket: requests are written as lines and matched to their responses by
//! id, every event line goes to the sink. When the socket closes every waiting request fails with `unavailable`
//! and [`Connection::closed`] resolves.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, Notify, oneshot};

use crate::protocol::{
    ErrorBody, ServerLine, encode_request, id_key, parse_server_line, valid_machine_id, valid_op,
};

/// Where event lines go (`{event, data}` values).
pub type EventSink = Arc<dyn Fn(Value) + Send + Sync>;

type Pending = Arc<std::sync::Mutex<HashMap<String, oneshot::Sender<Result<Value, ErrorBody>>>>>;

/// Request ids. They must never repeat, not even across app restarts: the daemon derives mail and task ids from
/// the caller and the request id (`MailId::derive`), so a reused id would make a new mail look like a retry of an
/// old one. A random per-process prefix plus a counter does that.
pub struct IdSource {
    prefix: String,
    next: AtomicU64,
}

impl IdSource {
    pub fn new() -> Self {
        let seed = RandomState::new().hash_one((SystemTime::now(), std::process::id()));
        Self {
            prefix: format!("app-{seed:016x}"),
            next: AtomicU64::new(1),
        }
    }

    pub fn next(&self) -> Value {
        Value::String(format!(
            "{}-{}",
            self.prefix,
            self.next.fetch_add(1, Ordering::Relaxed)
        ))
    }
}

impl Default for IdSource {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Connection {
    writer: Mutex<OwnedWriteHalf>,
    pending: Pending,
    token: String,
    open: Arc<AtomicBool>,
    closed: Arc<Notify>,
}

impl Connection {
    /// Connects and starts reading. `token` is the owner token, added to every request.
    pub async fn connect(socket: &Path, token: String, sink: EventSink) -> std::io::Result<Arc<Self>> {
        let stream = UnixStream::connect(socket).await?;
        let (read, write) = stream.into_split();
        let pending: Pending = Arc::default();
        let open = Arc::new(AtomicBool::new(true));
        let closed = Arc::new(Notify::new());
        let connection = Arc::new(Self {
            writer: Mutex::new(write),
            pending: pending.clone(),
            token,
            open: open.clone(),
            closed: closed.clone(),
        });
        tokio::spawn(async move {
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                match parse_server_line(&line) {
                    Ok(Some(ServerLine::Response { id, outcome })) => {
                        let waiter = id_key(&id).and_then(|key| lock(&pending).remove(&key));
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(outcome);
                        }
                    }
                    Ok(Some(ServerLine::Event(event))) => sink(event),
                    Ok(None) => {}
                    Err(error) => eprintln!("smurg-desktop: ignored a line from the daemon: {error}"),
                }
            }
            open.store(false, Ordering::SeqCst);
            let waiters: Vec<_> = lock(&pending).drain().map(|(_, w)| w).collect();
            for waiter in waiters {
                let _ = waiter.send(Err(ErrorBody::new(
                    "unavailable",
                    "the connection to the daemon closed",
                )));
            }
            closed.notify_waiters();
            closed.notify_one();
        });
        Ok(connection)
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// Resolves once the daemon closed the socket (at once when it already has).
    pub async fn closed(&self) {
        let notified = self.closed.notified();
        if !self.is_open() {
            return;
        }
        notified.await;
    }

    /// Sends one request and waits for its response. No timeout of its own: `login.wait` and `mail.check
    /// --wait` legitimately block; a closed socket ends every wait. `via` hands the request to another
    /// computer of the owner's account; its response comes back with the same id.
    pub async fn request(
        &self,
        id: Value,
        op: &str,
        params: Value,
        via: Option<&str>,
    ) -> Result<Value, ErrorBody> {
        if !valid_op(op) {
            return Err(ErrorBody::new("bad_request", format!("not an op name: {op:?}")));
        }
        if let Some(machine) = via
            && !valid_machine_id(machine)
        {
            return Err(ErrorBody::new(
                "bad_request",
                format!("not a machine id: {machine:?}"),
            ));
        }
        let key = id_key(&id)
            .ok_or_else(|| ErrorBody::new("bad_request", "a request id is a number or a string"))?;
        if !self.is_open() {
            return Err(ErrorBody::new(
                "unavailable",
                "the connection to the daemon closed",
            ));
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = lock(&self.pending);
            if pending.contains_key(&key) {
                return Err(ErrorBody::new(
                    "conflict",
                    "a request with this id is already waiting",
                ));
            }
            pending.insert(key.clone(), tx);
        }
        let line = encode_request(&id, op, params, &self.token, via);
        let written = {
            let mut writer = self.writer.lock().await;
            match writer.write_all(line.as_bytes()).await {
                Ok(()) => writer.flush().await,
                Err(e) => Err(e),
            }
        };
        if let Err(error) = written {
            lock(&self.pending).remove(&key);
            return Err(ErrorBody::new(
                "unavailable",
                format!("could not write to the daemon: {error}"),
            ));
        }
        rx.await.unwrap_or_else(|_| {
            Err(ErrorBody::new(
                "unavailable",
                "the connection to the daemon closed",
            ))
        })
    }

    /// How many requests wait for an answer (tests).
    pub fn waiting(&self) -> usize {
        lock(&self.pending).len()
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::mpsc;

    /// Removes the test's folder when the test ends (also when it fails).
    struct RemoveOnDrop(std::path::PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_socket(name: &str) -> (RemoveOnDrop, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("smurg-desktop-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("daemon.sock");
        (RemoveOnDrop(dir), path)
    }

    fn collecting_sink() -> (EventSink, mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(move |v| drop(tx.send(v))), rx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requests_match_responses_out_of_order_and_events_flow() {
        let (_dir, path) = temp_socket("order");
        let listener = UnixListener::bind(&path).unwrap();
        // The fake daemon: reads two requests, checks their envelope, answers the second first, sends an event
        // in between, then answers the first.
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let a: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let b: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            for req in [&a, &b] {
                let keys: Vec<_> = req.as_object().unwrap().keys().cloned().collect();
                assert_eq!(keys.len(), 4, "{req}");
                assert_eq!(req["auth"], json!({"owner": "secret"}));
            }
            assert_eq!(a["op"], "status");
            assert_eq!(b["op"], "session.list");
            assert_eq!(b["params"], json!({"machine": "m1"}));
            let reply =
                |id: &Value, result: Value| format!("{}\n", json!({"id": id, "ok": true, "result": result}));
            write
                .write_all(reply(&b["id"], json!({"sessions": []})).as_bytes())
                .await
                .unwrap();
            write
                .write_all(b"{\"event\":\"inbox\",\"data\":{\"items\":[]}}\n")
                .await
                .unwrap();
            // A response split over two writes must still be read as one line.
            let ra = reply(&a["id"], json!({"version": "0.8.0"}));
            let (x, y) = ra.split_at(10);
            write.write_all(x.as_bytes()).await.unwrap();
            write.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            write.write_all(y.as_bytes()).await.unwrap();
            // Keep the socket open until the client is done.
            let _ = lines.next_line().await;
        });

        let (sink, mut events) = collecting_sink();
        let conn = Connection::connect(&path, "secret".into(), sink).await.unwrap();
        let ids = IdSource::new();
        let (ra, rb) = tokio::join!(conn.request(ids.next(), "status", Value::Null, None), async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            conn.request(ids.next(), "session.list", json!({"machine": "m1"}), None)
                .await
        });
        assert_eq!(ra, Ok(json!({"version": "0.8.0"})));
        assert_eq!(rb, Ok(json!({"sessions": []})));
        assert_eq!(
            events.recv().await,
            Some(json!({"event": "inbox", "data": {"items": []}}))
        );
        assert_eq!(conn.waiting(), 0);
        drop(conn);
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn errors_pass_through_and_a_closed_socket_fails_waiting_requests() {
        let (_dir, path) = temp_socket("close");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let a: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let err =
                json!({"id": a["id"], "ok": false, "error": {"code": "forbidden", "message": "no grant"}});
            write.write_all(format!("{err}\n").as_bytes()).await.unwrap();
            // The second request is read and never answered: the daemon goes away.
            let _ = lines.next_line().await.unwrap();
        });
        let (sink, _events) = collecting_sink();
        let conn = Connection::connect(&path, "t".into(), sink).await.unwrap();
        let ids = IdSource::new();
        assert_eq!(
            conn.request(ids.next(), "session.input", json!({}), None).await,
            Err(ErrorBody::new("forbidden", "no grant"))
        );
        let waiting = conn.request(ids.next(), "login.wait", json!({}), None);
        let result = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap();
        assert_eq!(result.map_err(|e| e.code), Err("unavailable".to_owned()));
        tokio::time::timeout(Duration::from_secs(5), conn.closed())
            .await
            .unwrap();
        assert!(!conn.is_open());
        assert_eq!(
            conn.request(ids.next(), "status", json!({}), None)
                .await
                .map_err(|e| e.code),
            Err("unavailable".to_owned())
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn refuses_bad_op_names_before_writing() {
        let (_dir, path) = temp_socket("badop");
        let listener = UnixListener::bind(&path).unwrap();
        let accept = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
        let (sink, _events) = collecting_sink();
        let conn = Connection::connect(&path, "t".into(), sink).await.unwrap();
        let res = conn.request(json!(1), "status\n{\"x\":1}", json!({}), None).await;
        assert_eq!(res.map_err(|e| e.code), Err("bad_request".to_owned()));
        assert_eq!(
            conn.request(json!(null), "status", json!({}), None)
                .await
                .map_err(|e| e.code),
            Err("bad_request".into())
        );
        for bad in ["", "ABC", "0123456789abcdef0123456789abcdef\n{\"op\":\"stop\"}"] {
            assert_eq!(
                conn.request(json!(2), "status", json!({}), Some(bad))
                    .await
                    .map_err(|e| e.code),
                Err("bad_request".into()),
                "{bad:?}"
            );
        }
        assert_eq!(conn.waiting(), 0);
        accept.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_with_via_gets_the_response_that_carries_via() {
        let (_dir, path) = temp_socket("via");
        let listener = UnixListener::bind(&path).unwrap();
        let machine = "0123456789abcdef0123456789abcdef";
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let a: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(a["via"], machine);
            assert_eq!(a["auth"], json!({"owner": "t"}));
            // The other computer's event first, then its response: both carry `via`.
            let event = json!({"via": machine, "event": "sessions", "data": {"sessions": []}});
            let reply = json!({"id": a["id"], "ok": true, "result": {"machine_id": machine}, "via": machine});
            write
                .write_all(format!("{event}\n{reply}\n").as_bytes())
                .await
                .unwrap();
            let _ = lines.next_line().await;
        });
        let (sink, mut events) = collecting_sink();
        let conn = Connection::connect(&path, "t".into(), sink).await.unwrap();
        let ids = IdSource::new();
        assert_eq!(
            conn.request(ids.next(), "status", Value::Null, Some(machine))
                .await,
            Ok(json!({"machine_id": machine}))
        );
        assert_eq!(
            events.recv().await,
            Some(json!({"via": machine, "event": "sessions", "data": {"sessions": []}}))
        );
        drop(conn);
        server.abort();
    }

    #[test]
    fn ids_are_unique_and_carry_a_random_prefix() {
        let a = IdSource::new();
        let b = IdSource::new();
        let (x, y) = (a.next(), a.next());
        assert_ne!(x, y);
        assert_ne!(a.next(), b.next());
        assert!(x.as_str().unwrap().starts_with("app-"));
    }
}
