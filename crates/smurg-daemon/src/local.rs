//! The local connection between the `smurg` command (or the app) and the daemon of the same account.
//!
//! The address is always the path `run/daemon.sock` (`SMURG_SOCKET` names it in a session):
//!
//! - **Unix**: a Unix socket of mode 0600. The system keeps other accounts out and tells the daemon the
//!   connecting process.
//! - **Windows**: a small private file that names a port on `127.0.0.1`, a key and the daemon's
//!   process ([`tcp`]). Tokio has
//!   no Unix sockets there, and a named pipe cannot be made private without `unsafe` code. Every
//!   connection starts with a handshake in which both ends prove that they know the key, and neither
//!   sends it: the file is readable by this account only, so the other end is a process of this
//!   account, and a program that took the port of a daemon that is gone learns nothing (no owner token
//!   is ever sent to it). The client then names its own process, which the system does not tell for a
//!   TCP connection.
//!
//! After that both carry the same newline-delimited JSON, and every request still carries its auth.

use std::path::Path;
use tokio::io::{AsyncRead, AsyncWrite};

/// The client's end of a local connection.
#[cfg(unix)]
pub type Stream = std::os::unix::net::UnixStream;
/// The client's end of a local connection.
#[cfg(windows)]
pub type Stream = std::net::TcpStream;

/// Connects to the daemon whose address is `path`. Fails when no daemon answers there.
pub fn connect(path: &Path) -> std::io::Result<Stream> {
    #[cfg(unix)]
    {
        Stream::connect(path)
    }
    #[cfg(windows)]
    {
        tcp::connect(path)
    }
}

/// True when a daemon answers at `path`.
pub fn answers(path: &Path) -> bool {
    connect(path).is_ok()
}

/// What a connection reads from.
pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
/// What a connection writes to.
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

/// The daemon's end: it takes connections at one address.
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    inner: tcp::Listener,
}

/// Starts to listen at `path`. Refuses when another daemon answers there; replaces what a daemon that
/// is gone left behind.
pub async fn bind(path: &Path) -> std::io::Result<Listener> {
    if tokio::fs::try_exists(path).await.unwrap_or(false) {
        let probe = path.to_path_buf();
        let taken = tokio::task::spawn_blocking(move || answers(&probe))
            .await
            .unwrap_or(false);
        if taken {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("another smurg daemon is running ({})", path.display()),
            ));
        }
        tokio::fs::remove_file(path).await?;
    }
    #[cfg(unix)]
    {
        let inner = tokio::net::UnixListener::bind(path)?;
        crate::os::set_mode(path, 0o600)?;
        Ok(Listener { inner })
    }
    #[cfg(windows)]
    {
        Ok(Listener {
            inner: tcp::Listener::bind(path).await?,
        })
    }
}

/// A connection that was taken and not yet let in.
pub struct Incoming {
    #[cfg(unix)]
    stream: tokio::net::UnixStream,
    #[cfg(windows)]
    stream: tokio::net::TcpStream,
    #[cfg(windows)]
    key: tcp::Key,
}

impl Listener {
    /// Waits for the next connection.
    pub async fn accept(&self) -> std::io::Result<Incoming> {
        #[cfg(unix)]
        {
            let (stream, _) = self.inner.accept().await?;
            Ok(Incoming { stream })
        }
        #[cfg(windows)]
        {
            let stream = self.inner.accept().await?;
            Ok(Incoming {
                stream,
                key: self.inner.key(),
            })
        }
    }
}

impl Incoming {
    /// Lets the connection in: its two halves and the connecting process, when that is known. None
    /// when the other end is not a process of this account (Windows: it did not prove the key in
    /// time).
    pub async fn admit(self) -> Option<(Reader, Writer, Option<i32>)> {
        #[cfg(unix)]
        {
            let pid = self.stream.peer_cred().ok().and_then(|c| c.pid());
            let (r, w) = self.stream.into_split();
            Some((Box::new(r), Box::new(w), pid))
        }
        #[cfg(windows)]
        {
            let mut stream = self.stream;
            let pid = tcp::admit(&mut stream, &self.key).await.ok()?;
            let (r, w) = stream.into_split();
            Some((Box::new(r), Box::new(w), pid))
        }
    }
}

/// The transport of Windows: a port on `127.0.0.1` and a key, both in a private file, and a handshake
/// that proves the key in both directions. It is built on every system so that its tests run on
/// every system; only Windows uses it.
///
/// The handshake itself (its lines, the proofs, the address file's text) is
/// [`smurg_proto::local_tcp`], which the desktop app's shell uses too; this module reads and writes
/// it.
pub mod tcp {
    use smurg_proto::local_tcp::{self as hs, MAX_LINE};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::Path;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    #[cfg(test)]
    use tokio::io::AsyncWriteExt;

    pub use smurg_proto::local_tcp::{Endpoint, Key};

    /// How long a connect to the port may take. A daemon on this computer answers within
    /// milliseconds; a port nobody listens on is refused by Windows only after about two seconds.
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
    /// How long each end waits for a handshake line.
    const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

    fn bad(what: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string())
    }

    fn random_error(e: smurg_proto::Error) -> std::io::Error {
        std::io::Error::other(e.to_string())
    }

    /// Reads the address file.
    pub fn read_endpoint(path: &Path) -> std::io::Result<Endpoint> {
        let text = std::fs::read_to_string(path)?;
        Endpoint::parse(&text).map_err(bad)
    }

    /// Writes the address file: private, and whole or not at all.
    pub fn write_endpoint(end: &Endpoint, path: &Path) -> std::io::Result<()> {
        crate::util::write_atomic(path, end.to_text().as_bytes())
    }

    /// Reads one handshake line, byte by byte, so that nothing after it is taken.
    fn read_line(stream: &mut impl Read) -> std::io::Result<String> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            if stream.read(&mut byte)? == 0 {
                return Err(bad("the connection closed in the handshake"));
            }
            if byte[0] == b'\n' {
                return String::from_utf8(line).map_err(|_| bad("a handshake line is not text"));
            }
            if line.len() >= MAX_LINE {
                return Err(bad("a handshake line is too long"));
            }
            line.push(byte[0]);
        }
    }

    async fn read_line_async(stream: &mut tokio::net::TcpStream) -> std::io::Result<String> {
        let mut line = Vec::new();
        loop {
            let byte = stream.read_u8().await?;
            if byte == b'\n' {
                return String::from_utf8(line).map_err(|_| bad("a handshake line is not text"));
            }
            if line.len() >= MAX_LINE {
                return Err(bad("a handshake line is too long"));
            }
            line.push(byte);
        }
    }

    /// Connects to the daemon that wrote the address file `path` and proves the key in both
    /// directions. Fails when nothing listens on the port, and when what listens there does not know
    /// the key (it is not this account's daemon).
    pub fn connect(path: &Path) -> std::io::Result<std::net::TcpStream> {
        let end = read_endpoint(path)?;
        // A client does not try the port of a daemon that is gone: Windows refuses a connection to a
        // port nobody listens on only after a second or two, too long for a hook.
        if !crate::os::exists(end.pid) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "the daemon that wrote the address file is gone",
            ));
        }
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, end.port));
        let mut stream = std::net::TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let nc = hs::nonce().map_err(random_error)?;
        stream.write_all(hs::hello_line(&nc).as_bytes())?;
        let answer = read_line(&mut stream)?;
        let ns = hs::check_daemon(&end.key, &nc, &answer).map_err(bad)?;
        stream.write_all(hs::client_line(&end.key, &nc, ns, std::process::id()).as_bytes())?;
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        Ok(stream)
    }

    /// The daemon's listening port with its key.
    pub struct Listener {
        inner: tokio::net::TcpListener,
        key: Key,
    }

    impl Listener {
        /// Listens on a free port of `127.0.0.1` and writes the address file `path`.
        pub async fn bind(path: &Path) -> std::io::Result<Listener> {
            let inner = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let key = hs::new_key().map_err(random_error)?;
            let end = Endpoint {
                port: inner.local_addr()?.port(),
                key,
                pid: std::process::id(),
            };
            let file = path.to_path_buf();
            tokio::task::spawn_blocking(move || write_endpoint(&end, &file))
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))??;
            Ok(Listener { inner, key })
        }

        /// The key of this run.
        pub fn key(&self) -> Key {
            self.key
        }

        /// Waits for the next connection (not yet let in: see [`admit`]).
        pub async fn accept(&self) -> std::io::Result<tokio::net::TcpStream> {
            let (stream, _) = self.inner.accept().await?;
            stream.set_nodelay(true)?;
            Ok(stream)
        }
    }

    /// The daemon's side of the handshake on a new connection. Returns the process the client named
    /// (none when it named none that fits). Fails when the client does not prove the key within
    /// [`HANDSHAKE_TIMEOUT`]; the caller then drops the connection.
    pub async fn admit(stream: &mut tokio::net::TcpStream, key: &Key) -> std::io::Result<Option<i32>> {
        use tokio::io::AsyncWriteExt as _;
        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let hello = read_line_async(stream).await?;
            let nc = hs::check_hello(&hello).map_err(bad)?;
            let ns = hs::nonce().map_err(random_error)?;
            stream.write_all(hs::daemon_line(key, nc, &ns).as_bytes()).await?;
            let last = read_line_async(stream).await?;
            hs::check_client(key, nc, &ns, &last).map_err(bad)
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "the handshake took too long"))?
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A daemon's end that lets one client in and then echoes one line.
        async fn serve_one(l: Listener) -> std::io::Result<Option<i32>> {
            let mut s = l.accept().await?;
            let pid = admit(&mut s, &l.key()).await?;
            let line = read_line_async(&mut s).await?;
            s.write_all(format!("{line}\n").as_bytes()).await?;
            Ok(pid)
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_client_that_reads_the_address_file_is_let_in() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            let l = Listener::bind(&path).await.unwrap();
            let end = read_endpoint(&path).unwrap();
            assert_eq!(end.key, l.key());
            if cfg!(unix) {
                assert_eq!(crate::os::mode_of(&path), Some(0o600));
            }
            let server = tokio::spawn(serve_one(l));
            let p = path.clone();
            let echoed = tokio::task::spawn_blocking(move || {
                let mut c = connect(&p).unwrap();
                c.write_all(b"{\"op\":\"status\"}\n").unwrap();
                read_line(&mut c).unwrap()
            })
            .await
            .unwrap();
            assert_eq!(echoed, "{\"op\":\"status\"}");
            let pid = server.await.unwrap().unwrap();
            assert_eq!(pid, i32::try_from(std::process::id()).ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_client_with_another_key_is_not_let_in_and_learns_nothing() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            let l = Listener::bind(&path).await.unwrap();
            let port = read_endpoint(&path).unwrap().port;
            // The same port, a key the daemon does not have.
            let other = d.path().join("other.sock");
            write_endpoint(
                &Endpoint {
                    port,
                    key: [7u8; 32],
                    pid: std::process::id(),
                },
                &other,
            )
            .unwrap();
            let server = tokio::spawn(async move {
                let mut s = l.accept().await.unwrap();
                admit(&mut s, &l.key()).await
            });
            let refused = tokio::task::spawn_blocking(move || connect(&other))
                .await
                .unwrap();
            // The client stops first: the daemon's proof does not fit its key.
            assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            assert!(server.await.unwrap().is_err());
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_program_that_took_the_port_gets_no_proof_and_no_request() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            // Not a daemon: it holds the port of the address file and does not know the key.
            let squatter = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            write_endpoint(
                &Endpoint {
                    port: squatter.local_addr().unwrap().port(),
                    key: [9u8; 32],
                    pid: std::process::id(),
                },
                &path,
            )
            .unwrap();
            let seen = tokio::spawn(async move {
                let (mut s, _) = squatter.accept().await.unwrap();
                let hello = read_line_async(&mut s).await.unwrap();
                // It answers with a made-up proof.
                let reply = format!("{} {}\n", "ab".repeat(16), "cd".repeat(32));
                s.write_all(reply.as_bytes()).await.unwrap();
                let mut rest = Vec::new();
                let _ = s.read_to_end(&mut rest).await;
                (hello, rest)
            });
            let refused = tokio::task::spawn_blocking(move || connect(&path)).await.unwrap();
            assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            let (hello, rest) = seen.await.unwrap();
            assert!(hello.starts_with("smurg-local 1 "));
            // Nothing after the first line: no proof of the client's, no request, no token.
            assert!(rest.is_empty(), "{rest:?}");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_connection_that_says_nothing_or_nonsense_is_dropped() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            let l = Listener::bind(&path).await.unwrap();
            let port = read_endpoint(&path).unwrap().port;
            let server = tokio::spawn(async move {
                let mut s = l.accept().await.unwrap();
                admit(&mut s, &l.key()).await
            });
            let mut c = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
            c.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
            assert!(server.await.unwrap().is_err());
        }

        #[test]
        fn no_connection_is_tried_without_a_daemon() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            assert!(read_endpoint(&path).is_err());
            std::fs::write(&path, "{}").unwrap();
            assert_eq!(
                read_endpoint(&path).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
            let end = Endpoint {
                port: 5,
                key: [1u8; 32],
                pid: 4,
            };
            write_endpoint(&end, &path).unwrap();
            assert_eq!(read_endpoint(&path).unwrap(), end);
            // The process of the file is gone: no connection is tried.
            let gone = Endpoint {
                port: 5,
                key: [1u8; 32],
                pid: u32::MAX - 7,
            };
            write_endpoint(&gone, &path).unwrap();
            assert_eq!(
                connect(&path).unwrap_err().kind(),
                std::io::ErrorKind::ConnectionRefused
            );
        }
    }
}
