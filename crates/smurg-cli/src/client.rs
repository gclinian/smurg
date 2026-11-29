//! A blocking client of the daemon's local API (the CLI needs no async runtime except for `smurg
//! daemon`).

use smurg_proto::ErrorCode;
use smurg_proto::ids::SessionId;
use smurg_proto::local::{Auth, LocalOp, Request, RequestId, ServerMessage};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// An error the CLI prints as `error: <code>: <message>` and exits with.
#[derive(Debug)]
pub struct CliError {
    /// The code.
    pub code: ErrorCode,
    /// The message.
    pub message: String,
}

impl CliError {
    /// An error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CliError {
            code,
            message: message.into(),
        }
    }

    /// The exit code: 3 when the daemon is not running, 1 otherwise.
    pub fn exit_code(&self) -> i32 {
        if self.code == ErrorCode::DaemonNotRunning {
            3
        } else {
            1
        }
    }

    pub fn not_running() -> Self {
        CliError::new(
            ErrorCode::DaemonNotRunning,
            "the smurg daemon is not running (start it with `smurg daemon`)",
        )
    }
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::new(ErrorCode::Internal, e.to_string())
    }
}

/// The session this process runs in, from `SMURG_SESSION` and `SMURG_SESSION_TOKEN`.
pub fn session_env() -> Option<(SessionId, String)> {
    let s = std::env::var("SMURG_SESSION").ok().filter(|v| !v.is_empty())?;
    let t = std::env::var("SMURG_SESSION_TOKEN")
        .ok()
        .filter(|v| !v.is_empty())?;
    Some((s.parse().ok()?, t))
}

/// The state directory (`$SMURG_HOME` or `~/.smurg/node`).
pub fn state_dir() -> Result<PathBuf, CliError> {
    smurg_daemon::config::default_state_dir().map_err(CliError::from)
}

/// The socket: `$SMURG_SOCKET` (set in every session), else `<state>/run/daemon.sock`.
pub fn socket_path() -> Result<PathBuf, CliError> {
    if let Some(s) = std::env::var_os("SMURG_SOCKET").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(s));
    }
    Ok(smurg_daemon::StatePaths::new(state_dir()?).socket())
}

/// The auth of this process: a session's when it runs in one (agents can do only what section 9
/// lists), else the owner token from `run/owner.token`.
///
/// Inside a session without its session variables (an agent that unset them, or a Claude Code that
/// smurg did not start) the owner token is never read: `owner_only` (see [`crate::inside`]: a speed
/// bump, not a boundary; the daemon checks the auth itself).
pub fn auth() -> Result<Auth, CliError> {
    if let Some((session, token)) = session_env() {
        return Ok(Auth::Session { session, token });
    }
    if crate::inside::in_session() {
        return Err(crate::inside::owner_only());
    }
    let path = smurg_daemon::StatePaths::new(state_dir()?).owner_token();
    match std::fs::read_to_string(&path) {
        Ok(t) => Ok(Auth::Owner {
            owner: t.trim().to_string(),
        }),
        Err(_) => Err(CliError::not_running()),
    }
}

/// A random request id (`cli-<hex>`). Mail and task ids are derived from it, so a retry of the same
/// command must pass the same id with `--request-id`.
pub fn new_request_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    format!("cli-{}", hex::encode(b))
}

/// One connection to the daemon.
pub struct Client {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    auth: Auth,
    next: u64,
}

impl Client {
    /// Connects with this process's auth.
    pub fn connect() -> Result<Client, CliError> {
        let auth = auth()?;
        Client::connect_with(auth)
    }

    /// Connects with an auth.
    pub fn connect_with(auth: Auth) -> Result<Client, CliError> {
        let path = socket_path()?;
        let stream = UnixStream::connect(&path).map_err(|_| CliError::not_running())?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Client {
            stream,
            reader,
            auth,
            next: 1,
        })
    }

    /// Sends a request with a fresh numeric id and waits for its response (events are skipped).
    pub fn call<P: LocalOp>(&mut self, params: P) -> Result<P::Result, CliError> {
        let id = RequestId::Num(self.next);
        self.next += 1;
        self.call_id(id, params, Duration::from_secs(120))
    }

    /// Sends a request with a given id and read timeout.
    pub fn call_id<P: LocalOp>(
        &mut self,
        id: RequestId,
        params: P,
        timeout: Duration,
    ) -> Result<P::Result, CliError> {
        self.send(id.clone(), params)?;
        self.stream.set_read_timeout(Some(timeout))?;
        loop {
            let msg = self.read_message()?;
            if let ServerMessage::Response(r) = msg
                && r.id == id
            {
                return r.into_result().map_err(|e| CliError::new(e.code, e.message));
            }
        }
    }

    /// Writes a request without waiting.
    pub fn send<P: LocalOp>(&mut self, id: RequestId, params: P) -> Result<(), CliError> {
        let req = Request::new(id, params, self.auth.clone());
        let line = req
            .to_line()
            .map_err(|e| CliError::new(ErrorCode::Encode, e.to_string()))?;
        self.stream
            .write_all(line.as_bytes())
            .map_err(|_| CliError::not_running())
    }

    /// Reads the next response or event.
    pub fn read_message(&mut self) -> Result<ServerMessage, CliError> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err(CliError::new(
                ErrorCode::Unavailable,
                "the daemon closed the connection",
            )),
            Ok(_) => {
                ServerMessage::from_line(&line).map_err(|e| CliError::new(ErrorCode::Decode, e.to_string()))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Err(CliError::new(
                    ErrorCode::Timeout,
                    "the daemon did not answer in time",
                ))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// A clone of the socket for a second thread (attach).
    pub fn try_clone_stream(&self) -> Result<UnixStream, CliError> {
        Ok(self.stream.try_clone()?)
    }

    /// The auth in use.
    pub fn auth(&self) -> &Auth {
        &self.auth
    }
}
