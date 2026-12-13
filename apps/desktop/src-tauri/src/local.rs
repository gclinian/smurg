//! The shell's end of the local connection to the daemon (DESIGN.md sections 11 and 11a). The address is
//! always the path `run/daemon.sock` of the state folder:
//!
//! - **Unix**: the daemon's Unix socket (mode 0600).
//! - **Windows**: a private file of the daemon that names a port on `127.0.0.1`, a key and the daemon's
//!   process. The shell connects to the port and does the handshake of [`smurg_proto::local_tcp`], the
//!   same definition the daemon and the `smurg` command use: both ends prove the key and neither sends
//!   it, and the shell names its own process. Only then is the first request (with the owner token)
//!   written, so a program that took the port of a daemon that is gone gets one random number and no
//!   token.
//!
//! After that both carry the same newline-delimited JSON. The Windows transport ([`tcp`]) is built and
//! tested on every system; only Windows uses it.

use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

/// What a connection reads from.
pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
/// What a connection writes to.
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

/// Connects to the daemon whose address is `path`. Fails when no daemon of this account answers there.
pub async fn connect(path: &Path) -> std::io::Result<(Reader, Writer)> {
    #[cfg(unix)]
    {
        let (read, write) = tokio::net::UnixStream::connect(path).await?.into_split();
        Ok((Box::new(read), Box::new(write)))
    }
    #[cfg(windows)]
    {
        let (read, write) = tcp::connect(path).await?.into_split();
        Ok((Box::new(read), Box::new(write)))
    }
}

/// True when a daemon of this account answers at `path` (the connection is closed again).
pub async fn answers(path: &Path) -> bool {
    connect(path).await.is_ok()
}

/// The client side of the Windows transport: a port on `127.0.0.1` and the handshake of
/// [`smurg_proto::local_tcp`].
pub mod tcp {
    use std::net::Ipv4Addr;
    use std::path::Path;
    use std::time::Duration;

    use smurg_proto::local_tcp::{self as hs, Endpoint, MAX_LINE};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    /// How long a connect to the port may take. A daemon on this computer answers within milliseconds;
    /// Windows refuses a port nobody listens on only after about two seconds. (The `smurg` command
    /// first asks whether the daemon's process is there; the shell, which is no hook and retries with
    /// backoff anyway, waits at most this long instead.)
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
    /// How long the handshake may take.
    const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

    fn bad(what: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned())
    }

    fn timed_out(what: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::TimedOut, what.to_owned())
    }

    /// Reads one handshake line (without its newline), byte by byte, so that nothing after it is taken.
    pub(crate) async fn read_line(stream: &mut TcpStream) -> std::io::Result<String> {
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

    /// Reads the address file `path`, connects to its port and proves the key in both directions.
    /// Fails when nothing listens there, and when what listens does not know the key (it is not this
    /// account's daemon): then nothing but the first line was sent.
    pub async fn connect(path: &Path) -> std::io::Result<TcpStream> {
        let text = tokio::fs::read_to_string(path).await?;
        let end = Endpoint::parse(&text).map_err(bad)?;
        let mut stream = tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((Ipv4Addr::LOCALHOST, end.port)),
        )
        .await
        .map_err(|_| timed_out("the daemon's port did not answer"))??;
        stream.set_nodelay(true)?;
        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let nc = hs::nonce().map_err(|e| std::io::Error::other(e.to_string()))?;
            stream.write_all(hs::hello_line(&nc).as_bytes()).await?;
            let answer = read_line(&mut stream).await?;
            let ns = hs::check_daemon(&end.key, &nc, &answer).map_err(bad)?;
            let last = hs::client_line(&end.key, &nc, ns, std::process::id());
            stream.write_all(last.as_bytes()).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| timed_out("the handshake with the daemon took too long"))??;
        Ok(stream)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use smurg_proto::local_tcp::Key;

        fn address_file(dir: &Path, port: u16, key: Key) -> std::path::PathBuf {
            let path = dir.join("daemon.sock");
            let end = Endpoint {
                port,
                key,
                pid: std::process::id(),
            };
            std::fs::write(&path, end.to_text()).unwrap();
            path
        }

        #[tokio::test]
        async fn the_daemon_lets_the_shell_in_and_learns_its_process() {
            let dir = crate::local::testing::TestDir::new("tcp-ok");
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let key = [3u8; 32];
            let path = address_file(&dir, listener.local_addr().unwrap().port(), key);
            let daemon = tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let pid = crate::local::testing::admit(&mut s, &key).await.unwrap();
                let request = read_line(&mut s).await.unwrap();
                (pid, request)
            });
            let mut c = connect(&path).await.unwrap();
            c.write_all(b"{\"op\":\"status\"}\n").await.unwrap();
            let (pid, request) = daemon.await.unwrap();
            assert_eq!(pid, i32::try_from(std::process::id()).ok());
            assert_eq!(request, "{\"op\":\"status\"}");
        }

        #[tokio::test]
        async fn a_program_that_took_the_port_gets_no_proof_and_no_request() {
            let dir = crate::local::testing::TestDir::new("tcp-squat");
            // Not a daemon: it holds the port of the address file and does not know the key.
            let squatter = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let path = address_file(&dir, squatter.local_addr().unwrap().port(), [9u8; 32]);
            let seen = tokio::spawn(async move {
                let (mut s, _) = squatter.accept().await.unwrap();
                let hello = read_line(&mut s).await.unwrap();
                // It answers with a made-up proof.
                let reply = format!("{} {}\n", "ab".repeat(16), "cd".repeat(32));
                s.write_all(reply.as_bytes()).await.unwrap();
                let mut rest = Vec::new();
                let _ = s.read_to_end(&mut rest).await;
                (hello, rest)
            });
            let refused = connect(&path).await.unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
            let (hello, rest) = seen.await.unwrap();
            assert!(hello.starts_with("smurg-local 1 "), "{hello}");
            // Nothing after the first line: no proof of the shell's, no request, no token.
            assert!(rest.is_empty(), "{rest:?}");
        }

        #[tokio::test]
        async fn a_daemon_with_another_key_is_not_trusted() {
            let dir = crate::local::testing::TestDir::new("tcp-key");
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let path = address_file(&dir, listener.local_addr().unwrap().port(), [1u8; 32]);
            let daemon = tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                crate::local::testing::admit(&mut s, &[2u8; 32]).await
            });
            assert_eq!(
                connect(&path).await.unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
            assert!(daemon.await.unwrap().is_err());
        }

        #[tokio::test]
        async fn no_address_file_or_a_wrong_one_is_no_daemon() {
            let dir = crate::local::testing::TestDir::new("tcp-file");
            let path = dir.join("daemon.sock");
            assert!(connect(&path).await.is_err());
            std::fs::write(&path, "{}").unwrap();
            assert_eq!(
                connect(&path).await.unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    }
}

/// A stand-in daemon's end of the local connection, on this system's transport (tests).
#[cfg(test)]
pub mod testing {
    use std::path::{Path, PathBuf};

    use super::{Reader, Writer};

    /// A test's folder, removed when the test ends (also when it fails).
    pub struct TestDir(PathBuf);

    impl TestDir {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("smurg-desktop-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("run")).unwrap();
            Self(dir)
        }
    }

    impl std::ops::Deref for TestDir {
        type Target = PathBuf;
        fn deref(&self) -> &PathBuf {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The daemon's side of the handshake (the daemon's own is `smurg_daemon::local::tcp::admit`).
    pub async fn admit(
        stream: &mut tokio::net::TcpStream,
        key: &smurg_proto::local_tcp::Key,
    ) -> std::io::Result<Option<i32>> {
        use smurg_proto::local_tcp as hs;
        use tokio::io::AsyncWriteExt;
        let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned());
        let hello = super::tcp::read_line(stream).await?;
        let nc = hs::check_hello(&hello).map_err(bad)?;
        let ns = hs::nonce().map_err(|e| std::io::Error::other(e.to_string()))?;
        stream.write_all(hs::daemon_line(key, nc, &ns).as_bytes()).await?;
        let last = super::tcp::read_line(stream).await?;
        hs::check_client(key, nc, &ns, &last).map_err(bad)
    }

    /// Listens at the address `path` the way the daemon does on this system. Call it inside a tokio
    /// runtime (it may be called from a blocking thread of one).
    pub struct Listener {
        #[cfg(unix)]
        inner: tokio::net::UnixListener,
        #[cfg(windows)]
        inner: tokio::net::TcpListener,
        #[cfg(windows)]
        key: smurg_proto::local_tcp::Key,
    }

    impl Listener {
        pub fn bind(path: &Path) -> std::io::Result<Self> {
            #[cfg(unix)]
            {
                Ok(Self {
                    inner: tokio::net::UnixListener::bind(path)?,
                })
            }
            #[cfg(windows)]
            {
                let std = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
                std.set_nonblocking(true)?;
                let key =
                    smurg_proto::local_tcp::new_key().map_err(|e| std::io::Error::other(e.to_string()))?;
                let end = smurg_proto::local_tcp::Endpoint {
                    port: std.local_addr()?.port(),
                    key,
                    pid: std::process::id(),
                };
                std::fs::write(path, end.to_text())?;
                Ok(Self {
                    inner: tokio::net::TcpListener::from_std(std)?,
                    key,
                })
            }
        }

        /// The next connection, let in.
        pub async fn accept(&self) -> std::io::Result<(Reader, Writer)> {
            #[cfg(unix)]
            {
                let (stream, _) = self.inner.accept().await?;
                let (read, write) = stream.into_split();
                Ok((Box::new(read), Box::new(write)))
            }
            #[cfg(windows)]
            {
                let (mut stream, _) = self.inner.accept().await?;
                admit(&mut stream, &self.key).await?;
                let (read, write) = stream.into_split();
                Ok((Box::new(read), Box::new(write)))
            }
        }
    }
}
