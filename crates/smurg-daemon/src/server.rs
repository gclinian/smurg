//! The local API server on the Unix socket `run/daemon.sock` (mode 0600): newline-delimited JSON, one
//! task per connection, a line size limit. A bad client only ever closes its own connection.

use crate::Daemon;
use crate::api::{Conn, respond};
use crate::config::StatePaths;
use smurg_proto::ErrorCode;
use smurg_proto::local::{MAX_LINE_BYTES, Request, RequestId};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, watch};

/// The most connections served at once.
const MAX_CONNECTIONS: usize = 256;

/// Binds the socket. Refuses when another daemon answers on it; removes a stale socket file.
pub(crate) async fn bind(paths: &StatePaths) -> std::io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    let path = paths.socket();
    if tokio::fs::try_exists(&path).await.unwrap_or(false) {
        if tokio::net::UnixStream::connect(&path).await.is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("another smurg daemon is running ({})", path.display()),
            ));
        }
        tokio::fs::remove_file(&path).await?;
    }
    let l = UnixListener::bind(&path)?;
    tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
    Ok(l)
}

pub(crate) async fn serve(d: Arc<Daemon>, l: UnixListener) {
    let limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let mut stop = d.shutdown_rx();
    loop {
        let accepted = tokio::select! {
            a = l.accept() => a,
            _ = stop.changed() => return,
        };
        let Ok((stream, _)) = accepted else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let d = d.clone();
        // The connecting process, for the owner-auth check (fails closed: no pid, no owner auth).
        let pid = stream.peer_cred().ok().and_then(|c| c.pid());
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            serve_lines(d, r, w, Peer::Unix(pid)).await;
            drop(permit);
        });
    }
}

/// Where a connection comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Peer {
    /// The Unix socket, with the connecting process's pid when the system told it.
    Unix(Option<i32>),
    /// The WebSocket bridge (it checked the owner token in the URL and the Origin).
    Bridge,
    /// Another computer of the owner's account, over the channel between them (section 6a): its
    /// requests run as the owner's, without a token, while this computer lets it in.
    Own(smurg_proto::ids::MachineId),
}

/// What a line reader produced.
pub(crate) enum Inbound {
    Line(String),
    TooLong,
}

/// Reads newline-delimited lines up to `MAX_LINE_BYTES` into a channel.
async fn read_lines<R: AsyncRead + Unpin>(r: R, tx: mpsc::Sender<Inbound>) {
    let mut r = BufReader::with_capacity(64 * 1024, r);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let chunk = match r.fill_buf().await {
            Ok(c) => c,
            Err(_) => return,
        };
        if chunk.is_empty() {
            return;
        }
        let (take, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        if buf.len() + take > MAX_LINE_BYTES + 1 {
            let _ = tx.send(Inbound::TooLong).await;
            return;
        }
        buf.extend_from_slice(&chunk[..take]);
        r.consume(take);
        if done {
            let line = String::from_utf8_lossy(&buf).into_owned();
            buf.clear();
            if line.trim().is_empty() {
                continue;
            }
            if tx.send(Inbound::Line(line)).await.is_err() {
                return;
            }
        }
    }
}

async fn serve_lines<R, W>(d: Arc<Daemon>, r: R, mut w: W, peer: Peer)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (in_tx, in_rx) = mpsc::channel::<Inbound>(16);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(1024);
    let reader = tokio::spawn(read_lines(r, in_tx));
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if w.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    serve_conn(d, in_rx, out_tx, peer).await;
    reader.abort();
    let _ = writer.await;
}

/// The transport-independent loop of one connection: requests in, responses and events out.
pub(crate) async fn serve_conn(
    d: Arc<Daemon>,
    mut in_rx: mpsc::Receiver<Inbound>,
    out_tx: mpsc::Sender<String>,
    peer: Peer,
) {
    let (closed_tx, closed_rx) = watch::channel(false);
    let mut conn = Conn::new(out_tx.clone(), closed_rx, peer);
    let mut stop = d.shutdown_rx();
    loop {
        let msg = tokio::select! {
            m = in_rx.recv() => m,
            _ = stop.changed() => None,
        };
        let Some(msg) = msg else { break };
        let line = match msg {
            Inbound::Line(l) => l,
            Inbound::TooLong => {
                let _ = out_tx
                    .send(respond(
                        RequestId::Str(String::new()),
                        Err(crate::ApiError::too_large(format!(
                            "a request line is over {MAX_LINE_BYTES} bytes"
                        ))),
                    ))
                    .await;
                break;
            }
        };
        let req = match Request::from_line(&line) {
            Ok(r) => r,
            Err(e) => {
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| serde_json::from_value::<RequestId>(v.get("id")?.clone()).ok())
                    .unwrap_or(RequestId::Str(String::new()));
                let code = if line.contains("\"op\"") && e.to_string().contains("unknown variant") {
                    ErrorCode::UnknownOp
                } else {
                    ErrorCode::BadRequest
                };
                let _ = out_tx
                    .send(respond(id, Err(crate::ApiError::new(code, e.to_string()))))
                    .await;
                continue;
            }
        };
        // A request for another computer of the account is handed to it; its answer comes by itself.
        let resp = if req.via.is_some() {
            d.via(&mut conn, req).await
        } else {
            d.dispatch(&mut conn, req).await
        };
        if let Some(resp) = resp
            && out_tx.send(resp).await.is_err()
        {
            break;
        }
    }
    let _ = closed_tx.send(true);
    d.conn_gone(conn.id);
}
