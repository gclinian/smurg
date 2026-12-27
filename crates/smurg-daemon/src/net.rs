//! The daemon's connections to the relay: relay origins, TCP or TLS streams (rustls with the `ring`
//! provider and the webpki roots, no system OpenSSL), a small HTTP/1.1 client for the relay's JSON
//! routes, and the room WebSocket.
//!
//! Rules: `https://` / `wss://` everywhere; `http://` / `ws://` only for a loopback host (the dev
//! relay). Every read is bounded in size and time. Bearer tokens are sent only in the `Authorization`
//! header and never appear in an error message.

use crate::error::{ApiError, ApiResult};
use serde::Serialize;
use serde::de::DeserializeOwned;
use smurg_proto::ErrorCode;
use smurg_proto::relay::{HttpError, MAX_FRAME_BYTES, REASON_HEADER};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The largest HTTP response the daemon reads from the relay.
const MAX_HTTP_RESPONSE: usize = 1024 * 1024;
/// Connecting (TCP and TLS) gives up after this long.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// One HTTP exchange gives up after this long.
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// A relay origin: `https://host[:port]`, or `http://` for a loopback host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The normalized origin text (no trailing slash), for example `https://relay.smurg.ai`.
    pub origin: String,
    /// TLS (`https`).
    pub tls: bool,
    /// The host as written (an IPv6 address keeps its brackets).
    pub host: String,
    /// The port.
    pub port: u16,
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Parses and normalizes a relay origin.
pub fn parse_origin(text: &str) -> ApiResult<Origin> {
    let bad = |m: &str| ApiError::bad(format!("bad relay address {text:?}: {m}"));
    let t = text.trim().trim_end_matches('/');
    let (scheme, rest) = t.split_once("://").ok_or_else(|| bad("no scheme"))?;
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        return Err(bad("give only the origin, like https://relay.example"));
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && !h.ends_with(':') => {
            (h, Some(p.parse::<u16>().map_err(|_| bad("bad port"))?))
        }
        _ => (rest, None),
    };
    let host = host.to_ascii_lowercase();
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
        && !host.starts_with([':', '.', '-']);
    if !ok {
        return Err(bad("bad host"));
    }
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" if is_loopback_host(&host) => false,
        "http" => {
            return Err(bad(
                "the relay must be https (http only for a loopback dev relay)",
            ));
        }
        _ => return Err(bad("the scheme must be https")),
    };
    let default_port = if tls { 443 } else { 80 };
    let port = port.unwrap_or(default_port);
    let origin = if port == default_port {
        format!("{}://{host}", if tls { "https" } else { "http" })
    } else {
        format!("{}://{host}:{port}", if tls { "https" } else { "http" })
    };
    Ok(Origin {
        origin,
        tls,
        host,
        port,
    })
}

impl Origin {
    fn host_header(&self) -> String {
        let default_port = if self.tls { 443 } else { 80 };
        if self.port == default_port {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn connect_host(&self) -> &str {
        self.host.trim_start_matches('[').trim_end_matches(']')
    }
}

/// A plain or TLS connection to the relay.
pub enum Stream {
    /// `http` / `ws` (loopback only).
    Plain(TcpStream),
    /// `https` / `wss`.
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

fn tls_config() -> std::io::Result<Arc<rustls::ClientConfig>> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(c) = CFG.get() {
        return Ok(c.clone());
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| std::io::Error::other(format!("TLS setup: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let cfg = Arc::new(cfg);
    Ok(CFG.get_or_init(|| cfg).clone())
}

/// Opens a TCP (and, for `https`, TLS) connection to the relay.
pub async fn connect(o: &Origin) -> std::io::Result<Stream> {
    let fut = async {
        let tcp = TcpStream::connect((o.connect_host(), o.port)).await?;
        let _ = tcp.set_nodelay(true);
        if !o.tls {
            return Ok(Stream::Plain(tcp));
        }
        let name = rustls::pki_types::ServerName::try_from(o.connect_host().to_string())
            .map_err(|_| std::io::Error::other("the relay host is not a valid TLS name"))?;
        let tls = tokio_rustls::TlsConnector::from(tls_config()?)
            .connect(name, tcp)
            .await?;
        Ok(Stream::Tls(Box::new(tls)))
    };
    tokio::time::timeout(CONNECT_TIMEOUT, fut)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connecting to the relay timed out"))?
}

fn unreachable_relay(o: &Origin, e: impl std::fmt::Display) -> ApiError {
    ApiError::unavailable(format!("cannot reach the relay {}: {e}", o.origin))
}

/// One HTTP/1.1 exchange (`Connection: close`). Returns the status and the body.
pub async fn http(
    o: &Origin,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<Vec<u8>>,
) -> ApiResult<(u16, Vec<u8>)> {
    let fut = async {
        let mut s = connect(o).await.map_err(|e| unreachable_relay(o, e))?;
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: smurg/{}\r\nAccept: application/json\r\nConnection: close\r\n",
            o.host_header(),
            env!("CARGO_PKG_VERSION")
        );
        if let Some(t) = bearer {
            req.push_str("Authorization: Bearer ");
            req.push_str(t);
            req.push_str("\r\n");
        }
        let body = body.unwrap_or_default();
        if method != "GET" {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        req.push_str("\r\n");
        let mut bytes = req.into_bytes();
        bytes.extend_from_slice(&body);
        s.write_all(&bytes).await.map_err(|e| unreachable_relay(o, e))?;
        s.flush().await.map_err(|e| unreachable_relay(o, e))?;
        let mut buf = Vec::new();
        let mut limited = (&mut s).take((MAX_HTTP_RESPONSE + 64 * 1024) as u64);
        // A TLS peer that closes without close_notify is an error for rustls; the bytes read so far
        // are kept and parsed (the length rules below still apply).
        let _ = limited.read_to_end(&mut buf).await;
        parse_response(&buf).ok_or_else(|| unreachable_relay(o, "the relay's answer is not valid HTTP"))
    };
    tokio::time::timeout(HTTP_TIMEOUT, fut).await.map_err(|_| {
        ApiError::new(
            ErrorCode::Timeout,
            format!("the relay {} did not answer in time", o.origin),
        )
    })?
}

/// Parses a whole HTTP/1.1 response: status, then the body by `Content-Length` or chunked encoding.
fn parse_response(buf: &[u8]) -> Option<(u16, Vec<u8>)> {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut resp = httparse::Response::new(&mut headers);
    let n = match resp.parse(buf).ok()? {
        httparse::Status::Complete(n) => n,
        httparse::Status::Partial => return None,
    };
    let status = resp.code?;
    let mut chunked = false;
    let mut length = None;
    for h in resp.headers.iter() {
        if h.name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = std::str::from_utf8(h.value)
                .ok()?
                .to_ascii_lowercase()
                .contains("chunked");
        } else if h.name.eq_ignore_ascii_case("content-length") {
            length = Some(std::str::from_utf8(h.value).ok()?.trim().parse::<usize>().ok()?);
        }
    }
    let rest = &buf[n..];
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(l) = length {
        if l > MAX_HTTP_RESPONSE || rest.len() < l {
            return None;
        }
        rest[..l].to_vec()
    } else {
        rest.to_vec()
    };
    if body.len() > MAX_HTTP_RESPONSE {
        return None;
    }
    Some((status, body))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let i = b.windows(2).position(|w| w == b"\r\n")?;
        let line = std::str::from_utf8(&b[..i]).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        b = &b[i + 2..];
        if size == 0 {
            return Some(out);
        }
        if size > MAX_HTTP_RESPONSE || b.len() < size + 2 || out.len() + size > MAX_HTTP_RESPONSE {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

fn relay_error(status: u16, body: &[u8]) -> ApiError {
    match serde_json::from_slice::<HttpError>(body) {
        Ok(e) => ApiError::new(e.error, format!("the relay answered: {}", e.message)),
        Err(_) => ApiError::unavailable(format!("the relay answered HTTP {status}")),
    }
}

/// `POST` a JSON body; a 2xx answer is parsed as `Res`, an error answer becomes its code and message.
pub async fn post_json<Req: Serialize, Res: DeserializeOwned>(
    o: &Origin,
    path: &str,
    bearer: Option<&str>,
    req: &Req,
) -> ApiResult<Res> {
    let body = serde_json::to_vec(req).map_err(|e| ApiError::internal(e.to_string()))?;
    let (status, body) = http(o, "POST", path, bearer, Some(body)).await?;
    if !(200..300).contains(&status) {
        return Err(relay_error(status, &body));
    }
    serde_json::from_slice(&body)
        .map_err(|_| ApiError::unavailable(format!("the relay {} sent an unexpected answer", o.origin)))
}

/// `GET` a JSON document.
pub async fn get_json<Res: DeserializeOwned>(o: &Origin, path: &str) -> ApiResult<Res> {
    get_json_as(o, path, None).await
}

/// `GET` a JSON document as an account.
pub async fn get_json_as<Res: DeserializeOwned>(
    o: &Origin,
    path: &str,
    bearer: Option<&str>,
) -> ApiResult<Res> {
    let (status, body) = http(o, "GET", path, bearer, None).await?;
    if !(200..300).contains(&status) {
        return Err(relay_error(status, &body));
    }
    serde_json::from_slice(&body)
        .map_err(|_| ApiError::unavailable(format!("the relay {} sent an unexpected answer", o.origin)))
}

/// Why a room socket could not be opened.
#[derive(Debug)]
pub enum WsError {
    /// The relay answered the upgrade with an HTTP error (401: the token; 404 `no_workspace`: the
    /// workspace is not claimed).
    Refused {
        /// The status.
        status: u16,
        /// The error code, when the body had one.
        code: Option<ErrorCode>,
        /// The message.
        message: String,
    },
    /// The relay was not reachable or the upgrade failed otherwise.
    Other(String),
}

/// The room socket.
pub type RoomSocket = WebSocketStream<Stream>;

/// Opens the room socket `path` (from [`smurg_proto::relay::ws_path`] without a token) with the
/// bearer in `Authorization`.
pub async fn ws_connect(o: &Origin, path: &str, bearer: &str) -> Result<RoomSocket, WsError> {
    let url = format!("{}://{}{path}", if o.tls { "wss" } else { "ws" }, o.host_header());
    let mut req = url
        .into_client_request()
        .map_err(|e| WsError::Other(format!("bad room address: {e}")))?;
    let auth = HeaderValue::from_str(&format!("Bearer {bearer}"))
        .map_err(|_| WsError::Other("the session token is not a valid header value".into()))?;
    req.headers_mut().insert("authorization", auth);
    // The same header as every other request to the relay ([`http`]): the relay counts which versions
    // are in use.
    req.headers_mut().insert(
        "user-agent",
        HeaderValue::from_static(concat!("smurg/", env!("CARGO_PKG_VERSION"))),
    );
    let stream = connect(o)
        .await
        .map_err(|e| WsError::Other(format!("cannot reach the relay {}: {e}", o.origin)))?;
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES + 1024))
        .max_frame_size(Some(MAX_FRAME_BYTES + 1024));
    let fut = tokio_tungstenite::client_async_with_config(req, stream, Some(cfg));
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Err(_) => Err(WsError::Other("the room socket upgrade timed out".into())),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp))) => {
            let status = resp.status().as_u16();
            let body = resp.body().clone().unwrap_or_default();
            let (code, message) = match serde_json::from_slice::<HttpError>(&body) {
                Ok(e) => (Some(e.error), e.message),
                Err(_) => {
                    let reason = resp.headers().get(REASON_HEADER).and_then(|v| v.to_str().ok());
                    let text = reason.map_or_else(|| format!("HTTP {status}"), crate::peers::clip);
                    (None, text)
                }
            };
            Err(WsError::Refused {
                status,
                code,
                message,
            })
        }
        Ok(Err(e)) => Err(WsError::Other(format!("the room socket failed: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn origins() {
        let o = parse_origin("https://Relay.Example/").unwrap();
        assert_eq!(
            (o.origin.as_str(), o.tls, o.port),
            ("https://relay.example", true, 443)
        );
        let o = parse_origin("http://127.0.0.1:8787").unwrap();
        assert_eq!(
            (o.origin.as_str(), o.tls, o.port),
            ("http://127.0.0.1:8787", false, 8787)
        );
        assert_eq!(o.connect_host(), "127.0.0.1");
        let o = parse_origin("http://[::1]:9").unwrap();
        assert_eq!(o.connect_host(), "::1");
        assert_eq!(o.host_header(), "[::1]:9");
        assert!(parse_origin("http://relay.example").is_err());
        assert!(parse_origin("ftp://relay.example").is_err());
        assert!(parse_origin("https://relay.example/path").is_err());
        assert!(parse_origin("https://user@relay.example").is_err());
        assert!(parse_origin("relay.example").is_err());
    }

    #[tokio::test]
    async fn tls_setup_and_a_server_that_is_not_tls() {
        // the rustls config (ring provider, webpki roots) builds
        assert!(tls_config().is_ok());
        // a plain TCP server spoken to with TLS fails cleanly, never hangs
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            if let Ok((mut s, _)) = l.accept().await {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\nnot tls").await;
            }
        });
        let o = Origin {
            origin: format!("https://localhost:{port}"),
            tls: true,
            host: "localhost".into(),
            port,
        };
        assert!(connect(&o).await.is_err());
        server.abort();
    }

    #[test]
    fn responses() {
        let r = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(r), Some((200, b"{}".to_vec())));
        let r =
            b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse_response(r), Some((404, b"abcde".to_vec())));
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nab"),
            None
        );
        assert_eq!(parse_response(b"garbage"), None);
        let r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
        assert_eq!(parse_response(r), None);
    }
}
