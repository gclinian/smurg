//! `--ui-bridge <port>`: the local API over a WebSocket on 127.0.0.1, one JSON message per text frame,
//! for the desktop UI in development and tests (section 12). The upgrade needs the owner token as the
//! query value `?token=` and an `Origin` that is absent or a loopback origin; every request inside
//! still carries its own `auth`.

use crate::server::{Inbound, serve_conn};
use crate::{Daemon, util};
use futures_util::{SinkExt, StreamExt};
use smurg_proto::local::MAX_LINE_BYTES;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

pub(crate) async fn bind(port: u16) -> std::io::Result<(TcpListener, SocketAddr)> {
    let l = TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = l.local_addr()?;
    Ok((l, addr))
}

/// True for an origin of this computer: `http(s)://localhost`, `127.0.0.1` or `[::1]`, any port.
pub(crate) fn loopback_origin(origin: &str) -> bool {
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    let Some(rest) = rest else { return false };
    let host = if let Some(h) = rest.strip_prefix('[') {
        match h.split_once(']') {
            Some((h, tail)) if tail.is_empty() || tail.starts_with(':') => h,
            _ => return false,
        }
    } else {
        rest.split(':').next().unwrap_or("")
    };
    if rest.contains('/') {
        return false;
    }
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

fn query_token(req: &Request) -> Option<String> {
    let q = req.uri().query()?;
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "token")
        .map(|(_, v)| v.to_string())
}

fn refuse(status: StatusCode, why: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(why.to_string()));
    *r.status_mut() = status;
    r
}

pub(crate) async fn serve(d: Arc<Daemon>, l: TcpListener) {
    let mut stop = d.shutdown_rx();
    loop {
        let accepted = tokio::select! {
            a = l.accept() => a,
            _ = stop.changed() => return,
        };
        let Ok((stream, peer)) = accepted else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        let d = d.clone();
        tokio::spawn(async move {
            let token = d.owner_token().to_string();
            #[allow(clippy::result_large_err)] // the callback type is tungstenite's
            let check = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                match query_token(req) {
                    Some(t) if util::secret_eq(&t, &token) => {}
                    _ => return Err(refuse(StatusCode::UNAUTHORIZED, "the owner token is required")),
                }
                if let Some(o) = req.headers().get("origin") {
                    let ok = o.to_str().map(loopback_origin).unwrap_or(false);
                    if !ok {
                        return Err(refuse(
                            StatusCode::FORBIDDEN,
                            "this origin may not use the bridge",
                        ));
                    }
                }
                Ok(resp)
            };
            let cfg = WebSocketConfig::default().max_message_size(Some(MAX_LINE_BYTES));
            let Ok(ws) = tokio_tungstenite::accept_hdr_async_with_config(stream, check, Some(cfg)).await
            else {
                return;
            };
            let (mut sink, mut stream) = ws.split();
            let (in_tx, in_rx) = mpsc::channel::<Inbound>(16);
            let (out_tx, mut out_rx) = mpsc::channel::<String>(1024);
            let reader = tokio::spawn(async move {
                while let Some(msg) = stream.next().await {
                    match msg {
                        Ok(Message::Text(t)) => {
                            if in_tx.send(Inbound::Line(t.as_str().to_string())).await.is_err() {
                                break;
                            }
                        }
                        Ok(Message::Binary(_)) => {}
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            });
            let writer = tokio::spawn(async move {
                while let Some(line) = out_rx.recv().await {
                    let text = line.trim_end_matches('\n').to_string();
                    if sink.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                let _ = sink.close().await;
            });
            serve_conn(d, in_rx, out_tx, crate::server::Peer::Bridge).await;
            reader.abort();
            let _ = writer.await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::loopback_origin;

    #[test]
    fn origins() {
        for ok in [
            "http://localhost:5173",
            "http://127.0.0.1",
            "https://localhost",
            "http://[::1]:8080",
        ] {
            assert!(loopback_origin(ok), "{ok}");
        }
        for bad in [
            "http://evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "null",
            "file://",
            "http://localhost/x",
            "tauri://localhost",
        ] {
            assert!(!loopback_origin(bad), "{bad}");
        }
    }
}
