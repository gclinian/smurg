//! `smurg attach <session>`: the terminal in raw mode, the session's screen and output on stdout, the
//! keyboard into the session. Ctrl-] detaches.

use crate::client::{CliError, Client};
use smurg_proto::Base64Bytes;
use smurg_proto::ErrorCode;
use smurg_proto::ids::SessionId;
use smurg_proto::local::{
    AttachView, Event, RequestId, ServerMessage, SessionAttachParams, SessionDetachParams,
    SessionInputParams, SessionResizeParams, SubscribeParams, Topic,
};
use std::io::{Read, Write};

/// Ctrl-].
const DETACH: u8 = 0x1d;

struct RawMode {
    saved: Option<rustix::termios::Termios>,
}

impl RawMode {
    fn enter() -> RawMode {
        let stdin = std::io::stdin();
        if !rustix::termios::isatty(&stdin) {
            return RawMode { saved: None };
        }
        let Ok(saved) = rustix::termios::tcgetattr(&stdin) else {
            return RawMode { saved: None };
        };
        let mut raw = saved.clone();
        raw.make_raw();
        let _ = rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &raw);
        RawMode { saved: Some(saved) }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(t) = &self.saved {
            let _ = rustix::termios::tcsetattr(std::io::stdin(), rustix::termios::OptionalActions::Now, t);
        }
    }
}

pub fn run(mut c: Client, session: SessionId) -> Result<(), CliError> {
    if let Ok(ws) = rustix::termios::tcgetwinsize(std::io::stdout())
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        let _ = c.call(SessionResizeParams {
            session,
            cols: ws.ws_col,
            rows: ws.ws_row,
        });
    }
    c.send(
        RequestId::Str("subscribe".into()),
        SubscribeParams {
            workspace: None,
            topics: vec![Topic::Sessions],
        },
    )?;
    let attach_id = RequestId::Str("attach".into());
    c.send(
        attach_id.clone(),
        SessionAttachParams {
            workspace: None,
            machine: None,
            session,
            have_offset: None,
        },
    )?;
    let mut writer = c.try_clone_stream()?;
    let auth = c.auth().clone();
    let raw = RawMode::enter();
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b[2J\x1b[H");
    // Keyboard thread: bytes to session.input until Ctrl-].
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        let mut n_req: u64 = 1_000_000;
        loop {
            // The end of the input detaches too (input from a pipe).
            let n = stdin.read(&mut buf).unwrap_or(0);
            let mut data = &buf[..n];
            let detach = if n == 0 {
                Some(0)
            } else {
                data.iter().position(|&b| b == DETACH)
            };
            if let Some(i) = detach {
                data = &data[..i];
            }
            if !data.is_empty() {
                n_req += 1;
                let req = smurg_proto::local::Request::new(
                    n_req,
                    SessionInputParams {
                        workspace: None,
                        machine: None,
                        session,
                        data: Base64Bytes::new(data.to_vec()),
                    },
                    auth.clone(),
                );
                if let Ok(line) = req.to_line()
                    && writer.write_all(line.as_bytes()).is_err()
                {
                    break;
                }
            }
            if detach.is_some() {
                let req = smurg_proto::local::Request::new(
                    "detach",
                    SessionDetachParams {
                        workspace: None,
                        machine: None,
                        session,
                    },
                    auth.clone(),
                );
                if let Ok(line) = req.to_line() {
                    let _ = writer.write_all(line.as_bytes());
                }
                let _ = writer.shutdown(std::net::Shutdown::Write);
                break;
            }
        }
    });
    let result = pump(&mut c, session, &attach_id, &mut out);
    drop(raw);
    let _ = write!(out, "\r\n[detached from {session}]\r\n");
    let _ = out.flush();
    result
}

fn pump(
    c: &mut Client,
    session: SessionId,
    attach_id: &RequestId,
    out: &mut std::io::Stdout,
) -> Result<(), CliError> {
    let mut stream_err = None;
    loop {
        let msg = match c.read_message() {
            Ok(m) => m,
            Err(e) if e.code == ErrorCode::Timeout => continue,
            Err(e) => {
                if e.code != ErrorCode::Unavailable {
                    stream_err = Some(e);
                }
                break;
            }
        };
        match msg {
            ServerMessage::Response(r) if &r.id == attach_id => {
                let res: smurg_proto::local::SessionAttachResult =
                    r.into_result().map_err(|e| CliError::new(e.code, e.message))?;
                let bytes = match res.data {
                    AttachView::Snapshot { screen, .. } => screen.into_inner(),
                    AttachView::Tail { data, .. } => data.into_inner(),
                };
                let _ = out.write_all(&bytes);
                let _ = out.flush();
            }
            ServerMessage::Response(r) if r.id == RequestId::Str("detach".into()) => break,
            ServerMessage::Response(r) if !r.ok => {
                if r.error.is_some_and(|e| e.code == ErrorCode::Conflict) {
                    break; // the session exited
                }
            }
            ServerMessage::Response(_) => {}
            ServerMessage::Event(Event::Output(o)) if o.session == session => {
                let _ = out.write_all(o.data.as_slice());
                let _ = out.flush();
            }
            ServerMessage::Event(Event::Sessions(s)) => {
                if s.sessions
                    .iter()
                    .any(|i| i.id == session && i.status == smurg_proto::types::SessionStatus::Exited)
                {
                    break;
                }
            }
            ServerMessage::Event(_) => {}
        }
    }
    match stream_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
