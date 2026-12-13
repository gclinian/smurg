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
/// The handshake, one line each (`nc`, `ns`: 16 random bytes in hex; a proof: BLAKE2s-256 over the
/// key, a label, both nonces and the rest of the line, in hex):
///
/// ```text
/// client: smurg-local 1 <nc>
/// daemon: <ns> <proof "daemon">
/// client: <pid> <proof "client">
/// ```
///
/// The client checks the daemon's proof before it sends anything else, so a program that only holds
/// the port gets one random number. The daemon checks the client's proof before it reads a request.
pub mod tcp {
    use blake2::{Blake2s256, Digest};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::Path;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The key of one daemon run.
    pub type Key = [u8; 32];

    /// The first word of the handshake.
    const HELLO: &str = "smurg-local 1";
    /// The longest handshake line.
    const MAX_LINE: usize = 256;
    /// How long a connect to the port may take. A daemon on this computer answers within
    /// milliseconds; a port nobody listens on is refused by Windows only after about two seconds.
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
    /// How long each end waits for a handshake line.
    const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

    fn bad(what: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string())
    }

    /// The address file's content: where the daemon listens and the key of this run.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Endpoint {
        /// The port on `127.0.0.1`.
        pub port: u16,
        /// The key.
        pub key: Key,
        /// The daemon's process. A client does not try the port of a daemon that is gone: Windows
        /// refuses a connection to a port nobody listens on only after a second or two, too long for
        /// a hook.
        pub pid: u32,
    }

    impl Endpoint {
        /// Reads the address file.
        pub fn read(path: &Path) -> std::io::Result<Endpoint> {
            let text = std::fs::read_to_string(path)?;
            let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| bad("not an address file"))?;
            let port = v
                .get("port")
                .and_then(serde_json::Value::as_u64)
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p != 0)
                .ok_or_else(|| bad("the address file names no port"))?;
            let key = v
                .get("key")
                .and_then(serde_json::Value::as_str)
                .and_then(|k| hex::decode(k).ok())
                .and_then(|k| Key::try_from(k).ok())
                .ok_or_else(|| bad("the address file holds no key"))?;
            let pid = v
                .get("pid")
                .and_then(serde_json::Value::as_u64)
                .and_then(|p| u32::try_from(p).ok())
                .filter(|p| *p != 0)
                .ok_or_else(|| bad("the address file names no process"))?;
            Ok(Endpoint { port, key, pid })
        }

        /// Writes the address file: private, and whole or not at all.
        pub fn write(&self, path: &Path) -> std::io::Result<()> {
            let text =
                serde_json::json!({ "port": self.port, "key": hex::encode(self.key), "pid": self.pid })
                    .to_string();
            crate::util::write_atomic(path, format!("{text}\n").as_bytes())
        }
    }

    /// The proof of `role` for the nonces `nc` and `ns` and the text `rest`.
    fn proof(key: &Key, role: &str, nc: &str, ns: &str, rest: &str) -> String {
        let mut h = Blake2s256::new();
        for part in [
            key.as_slice(),
            role.as_bytes(),
            nc.as_bytes(),
            ns.as_bytes(),
            rest.as_bytes(),
        ] {
            // Each part with its length, so that no two different inputs give the same bytes.
            h.update((part.len() as u64).to_le_bytes());
            h.update(part);
        }
        hex::encode(h.finalize())
    }

    fn nonce() -> std::io::Result<String> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(hex::encode(b))
    }

    fn is_nonce(s: &str) -> bool {
        s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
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
        let end = Endpoint::read(path)?;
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
        let nc = nonce()?;
        stream.write_all(format!("{HELLO} {nc}\n").as_bytes())?;
        let answer = read_line(&mut stream)?;
        let (ns, theirs) = answer
            .split_once(' ')
            .ok_or_else(|| bad("not a daemon's answer"))?;
        if !is_nonce(ns) || !crate::util::secret_eq(theirs, &proof(&end.key, "daemon", &nc, ns, "")) {
            return Err(bad("what answers on the port is not this account's daemon"));
        }
        let pid = std::process::id().to_string();
        let mine = proof(&end.key, "client", &nc, ns, &pid);
        stream.write_all(format!("{pid} {mine}\n").as_bytes())?;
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
            let mut key = [0u8; 32];
            getrandom::fill(&mut key).map_err(|e| std::io::Error::other(e.to_string()))?;
            let end = Endpoint {
                port: inner.local_addr()?.port(),
                key,
                pid: std::process::id(),
            };
            let file = path.to_path_buf();
            tokio::task::spawn_blocking(move || end.write(&file))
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
        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let hello = read_line_async(stream).await?;
            let nc = hello
                .strip_prefix(HELLO)
                .and_then(|r| r.strip_prefix(' '))
                .filter(|n| is_nonce(n))
                .ok_or_else(|| bad("not a smurg client"))?;
            let ns = nonce()?;
            let mine = proof(key, "daemon", nc, &ns, "");
            stream.write_all(format!("{ns} {mine}\n").as_bytes()).await?;
            let last = read_line_async(stream).await?;
            let (pid, theirs) = last.split_once(' ').ok_or_else(|| bad("not a client's proof"))?;
            if !crate::util::secret_eq(theirs, &proof(key, "client", nc, &ns, pid)) {
                return Err(bad("the client does not know the key"));
            }
            Ok(pid.parse::<i32>().ok().filter(|p| *p > 0))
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
            let end = Endpoint::read(&path).unwrap();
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
            let port = Endpoint::read(&path).unwrap().port;
            // The same port, a key the daemon does not have.
            let other = d.path().join("other.sock");
            Endpoint {
                port,
                key: [7u8; 32],
                pid: std::process::id(),
            }
            .write(&other)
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
            Endpoint {
                port: squatter.local_addr().unwrap().port(),
                key: [9u8; 32],
                pid: std::process::id(),
            }
            .write(&path)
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
            let port = Endpoint::read(&path).unwrap().port;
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
        fn an_address_file_that_is_not_one_is_refused() {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("daemon.sock");
            assert!(Endpoint::read(&path).is_err());
            let key = "01".repeat(32);
            for text in [
                String::new(),
                "{}".to_string(),
                format!("{{\"port\":0,\"key\":\"{key}\",\"pid\":4}}"),
                format!("{{\"port\":70000,\"key\":\"{key}\",\"pid\":4}}"),
                "{\"port\":5,\"key\":\"zz\",\"pid\":4}".to_string(),
                format!("{{\"port\":5,\"key\":\"{key}\"}}"),
            ] {
                std::fs::write(&path, &text).unwrap();
                assert!(Endpoint::read(&path).is_err(), "{text}");
            }
            let end = Endpoint {
                port: 5,
                key: [1u8; 32],
                pid: 4,
            };
            end.write(&path).unwrap();
            assert_eq!(Endpoint::read(&path).unwrap(), end);
            // The process of the file is gone: no connection is tried.
            let gone = Endpoint {
                port: 5,
                key: [1u8; 32],
                pid: u32::MAX - 7,
            };
            gone.write(&path).unwrap();
            assert_eq!(
                connect(&path).unwrap_err().kind(),
                std::io::ErrorKind::ConnectionRefused
            );
        }

        #[test]
        fn a_proof_depends_on_every_part() {
            let k = [3u8; 32];
            let p = proof(&k, "daemon", "aa", "bb", "");
            assert_eq!(p.len(), 64);
            assert_ne!(p, proof(&[4u8; 32], "daemon", "aa", "bb", ""));
            assert_ne!(p, proof(&k, "client", "aa", "bb", ""));
            assert_ne!(p, proof(&k, "daemon", "aab", "b", ""));
            assert_ne!(p, proof(&k, "daemon", "aa", "bb", "1"));
        }
    }
}
