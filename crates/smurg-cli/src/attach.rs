//! `smurg attach <session>`: the terminal in raw mode, the session's screen and output on stdout, the
//! keyboard into the session. Ctrl-] detaches.
//!
//! - **Offsets**: every output chunk carries the offset of its first byte. The view keeps the offset
//!   it expects next; a chunk that repeats bytes is cut, and a gap (the daemon drops chunks for a slow
//!   viewer) makes it attach again with `have_offset`, which answers with the missing tail (or a new
//!   screen).
//! - **The terminal is given back** on every way out: a normal detach, the end of input, an error, a
//!   panic (a guard and a panic hook) and SIGINT/SIGTERM/SIGHUP (a signal thread). The mode saved at
//!   the start is restored and what a program may have left on is reset: mouse reporting, bracketed
//!   paste, focus events, the alternate screen, a hidden cursor, the scroll region, colours.
//! - **Filter** ([`Filter`]): the bytes of a session of another machine are written by someone else.
//!   For those, only colour and link OSC sequences pass (OSC 4, 8, 10–12, 104, 110–112); everything
//!   else, among them OSC 52 (the clipboard) and OSC 0/1/2 (the title), and every DCS, APC, PM and SOS
//!   string is dropped, also when a sequence is split across chunks. For a session of this machine
//!   bytes pass, except OSC 52 unless `--allow-clipboard`.

use crate::client::{CliError, Client};
use smurg_proto::Base64Bytes;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId};
use smurg_proto::local::{
    AttachView, Event, RequestId, ServerMessage, SessionAttachParams, SessionDetachParams,
    SessionInputParams, SessionResizeParams, SubscribeParams, Topic,
};
use std::io::{Read, Write};
use std::sync::Mutex;

/// Ctrl-].
const DETACH: u8 = 0x1d;

/// What `restore` writes: mouse reporting off (all modes), bracketed paste off, focus events off,
/// application cursor keys and keypad off, the main screen, the cursor shown, the whole screen as the
/// scroll region, default colours and attributes, autowrap on.
const RESET: &[u8] = b"\x1b[?1000l\x1b[?1001l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\
\x1b[?2004l\x1b[?1004l\x1b[?1l\x1b>\x1b[?1049l\x1b[?47l\x1b[?1047l\x1b[?25h\x1b[r\x1b[0m\x1b[?7h";

/// The terminal of this process: its size, raw mode, and the signals that end an attach.
#[cfg(unix)]
mod tty {
    /// A terminal mode to go back to.
    pub type Mode = rustix::termios::Termios;

    /// Columns and rows of the terminal on stdout, when it is one.
    pub fn size() -> Option<(u16, u16)> {
        match rustix::termios::tcgetwinsize(std::io::stdout()) {
            Ok(w) if w.ws_col > 0 && w.ws_row > 0 => Some((w.ws_col, w.ws_row)),
            _ => None,
        }
    }

    /// Puts the terminal on stdin into raw mode and returns the mode it had. None when stdin is no
    /// terminal.
    pub fn enter_raw() -> Option<Mode> {
        let stdin = std::io::stdin();
        if !rustix::termios::isatty(&stdin) {
            return None;
        }
        let orig = rustix::termios::tcgetattr(&stdin).ok()?;
        let mut raw = orig.clone();
        raw.make_raw();
        let _ = rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &raw);
        Some(orig)
    }

    /// Gives the terminal the mode `mode` again.
    pub fn leave_raw(mode: &Mode) {
        let _ = rustix::termios::tcsetattr(std::io::stdin(), rustix::termios::OptionalActions::Now, mode);
    }

    /// Waits for a signal that ends the process (interrupt, terminate, hangup) and returns the exit
    /// code that belongs to it. None when the signals cannot be watched.
    pub async fn ending_signal() -> Option<i32> {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut int), Ok(mut term), Ok(mut hup)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) else {
            return None;
        };
        Some(tokio::select! {
            _ = int.recv() => 130,
            _ = term.recv() => 143,
            _ = hup.recv() => 129,
        })
    }
}

/// The terminal of this process on Windows: nothing yet. `smurg attach` needs the console in a mode
/// that passes key presses on as the bytes a Unix terminal sends, which is not built; [`run`] says so.
#[cfg(windows)]
mod tty {
    /// A terminal mode to go back to.
    pub struct Mode;

    /// Columns and rows of the terminal on stdout: not known.
    pub fn size() -> Option<(u16, u16)> {
        None
    }

    /// Raw mode is not entered.
    pub fn enter_raw() -> Option<Mode> {
        None
    }

    /// Nothing to give back.
    pub fn leave_raw(_mode: &Mode) {}

    /// Ctrl-C ends the process with the code a Unix interrupt gives.
    pub async fn ending_signal() -> Option<i32> {
        tokio::signal::ctrl_c().await.ok().map(|()| 130)
    }
}

/// Columns and rows of the terminal on stdout, when it is one and its size is known.
pub fn terminal_size() -> Option<(u16, u16)> {
    tty::size()
}

/// The terminal mode saved when attach started; taken (so restored once) by [`restore`].
static SAVED: Mutex<Option<tty::Mode>> = Mutex::new(None);

fn saved() -> std::sync::MutexGuard<'static, Option<tty::Mode>> {
    match SAVED.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// Gives the terminal back: the saved mode and [`RESET`]. Safe to call more than once and from any
/// thread; only the first call after [`RawMode::enter`] does anything.
pub fn restore() {
    let t = saved().take();
    if let Some(t) = t {
        let mut o = std::io::stdout();
        let _ = o.write_all(RESET);
        let _ = o.flush();
        tty::leave_raw(&t);
    }
}

/// Raw mode while it lives; dropping it calls [`restore`].
struct RawMode;

impl RawMode {
    fn enter() -> RawMode {
        // The handlers are in place before the mode changes; a signal between the two finds the
        // saved mode and gives it back.
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            install_handlers();
        }
        let mut slot = saved();
        if let Some(orig) = tty::enter_raw() {
            *slot = Some(orig);
        }
        RawMode
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        restore();
    }
}

/// A panic hook and a signal thread that both call [`restore`] (once per process).
fn install_handlers() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            prev(info);
        }));
        std::thread::spawn(|| {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_io().build() else {
                return;
            };
            rt.block_on(async {
                let Some(code) = tty::ending_signal().await else {
                    return;
                };
                restore();
                std::process::exit(code);
            });
        });
    });
}

/// Where the bytes come from, for [`Filter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A session of another machine: only colour and link OSC sequences pass; no DCS/APC/PM/SOS.
    Remote,
    /// A session of this machine: everything passes but OSC 52, unless `clipboard`.
    Local {
        /// `--allow-clipboard`.
        clipboard: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Ground,
    /// After ESC.
    Esc,
    /// After the first byte of a UTF-8 encoded C1 control (0xC2).
    C2,
    /// Reading the number of an OSC (held in `num`, the introducer in `intro`).
    OscNum,
    /// Inside an OSC/DCS/APC/PM/SOS string: passed or dropped up to its terminator.
    Str {
        pass: bool,
        esc: bool,
        c2: bool,
    },
}

/// A streaming filter of terminal escape sequences (see the module docs). Sequences split across
/// chunks are handled: the state carries over to the next [`Filter::feed`].
pub struct Filter {
    source: Source,
    st: St,
    intro: Vec<u8>,
    num: Vec<u8>,
}

/// The longest OSC number read before the decision.
const MAX_OSC_NUM: usize = 8;

impl Filter {
    /// A filter for bytes from `source`.
    pub fn new(source: Source) -> Filter {
        Filter {
            source,
            st: St::Ground,
            intro: Vec::new(),
            num: Vec::new(),
        }
    }

    fn osc_allowed(&self, n: Option<u32>) -> bool {
        match self.source {
            Source::Remote => matches!(n, Some(4 | 8 | 10 | 11 | 12 | 104 | 110 | 111 | 112)),
            Source::Local { clipboard } => clipboard || n != Some(52),
        }
    }

    fn strings_allowed(&self) -> bool {
        self.source != Source::Remote
    }

    /// Filters one chunk into `out`.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &b in input {
            self.byte(b, out);
        }
    }

    fn byte(&mut self, b: u8, out: &mut Vec<u8>) {
        // A byte may be looked at twice: once ending a state, once in the next one.
        let mut b = Some(b);
        while let Some(x) = b.take() {
            match self.st {
                St::Ground => match x {
                    0x1b => self.st = St::Esc,
                    0xc2 => self.st = St::C2,
                    _ => out.push(x),
                },
                St::Esc => match x {
                    b']' => self.start_osc(&[0x1b, b']']),
                    b'P' | b'_' | b'^' | b'X' => self.start_str(&[0x1b, x], out),
                    _ => {
                        out.push(0x1b);
                        self.st = St::Ground;
                        b = Some(x);
                    }
                },
                St::C2 => match x {
                    0x9d => self.start_osc(&[0xc2, 0x9d]),
                    0x90 | 0x9f | 0x9e | 0x98 => self.start_str(&[0xc2, x], out),
                    _ => {
                        out.push(0xc2);
                        self.st = St::Ground;
                        b = Some(x);
                    }
                },
                St::OscNum => {
                    if x.is_ascii_digit() && self.num.len() < MAX_OSC_NUM {
                        self.num.push(x);
                    } else {
                        let n = std::str::from_utf8(&self.num).ok().and_then(|s| s.parse().ok());
                        let pass = self.osc_allowed(n);
                        if pass {
                            out.extend_from_slice(&self.intro);
                            out.extend_from_slice(&self.num);
                        }
                        self.st = St::Str {
                            pass,
                            esc: false,
                            c2: false,
                        };
                        b = Some(x);
                    }
                }
                St::Str { pass, esc, c2 } => {
                    if esc {
                        if x == b'\\' {
                            if pass {
                                out.extend_from_slice(b"\x1b\\");
                            }
                            self.st = St::Ground;
                        } else {
                            // ESC and anything else ends the string and starts a new sequence.
                            self.st = St::Esc;
                            b = Some(x);
                        }
                    } else if c2 {
                        if x == 0x9c {
                            if pass {
                                out.extend_from_slice(&[0xc2, 0x9c]);
                            }
                            self.st = St::Ground;
                        } else {
                            if pass {
                                out.push(0xc2);
                            }
                            self.st = St::Str {
                                pass,
                                esc: false,
                                c2: false,
                            };
                            b = Some(x);
                        }
                    } else {
                        match x {
                            // BEL ends an OSC; CAN and SUB cancel any string.
                            0x07 | 0x18 | 0x1a => {
                                if pass {
                                    out.push(x);
                                }
                                self.st = St::Ground;
                            }
                            0x1b => {
                                self.st = St::Str {
                                    pass,
                                    esc: true,
                                    c2: false,
                                }
                            }
                            0xc2 => {
                                self.st = St::Str {
                                    pass,
                                    esc: false,
                                    c2: true,
                                }
                            }
                            _ => {
                                if pass {
                                    out.push(x);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn start_osc(&mut self, intro: &[u8]) {
        self.intro = intro.to_vec();
        self.num.clear();
        self.st = St::OscNum;
    }

    fn start_str(&mut self, intro: &[u8], out: &mut Vec<u8>) {
        let pass = self.strings_allowed();
        if pass {
            out.extend_from_slice(intro);
        }
        self.st = St::Str {
            pass,
            esc: false,
            c2: false,
        };
    }

    /// The end of the bytes: what is held back is written (a lone ESC) or dropped (an unfinished OSC
    /// that would not pass).
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        match self.st {
            St::Esc => out.push(0x1b),
            St::C2 => out.push(0xc2),
            St::OscNum => {
                let n = std::str::from_utf8(&self.num).ok().and_then(|s| s.parse().ok());
                if self.osc_allowed(n) {
                    out.extend_from_slice(&self.intro);
                    out.extend_from_slice(&self.num);
                }
            }
            St::Ground | St::Str { .. } => {}
        }
        self.st = St::Ground;
    }
}

/// Filters a whole text at once (`smurg files read` on a terminal).
pub fn filter_once(data: &[u8], remote: bool, clipboard: bool) -> Vec<u8> {
    let mut f = Filter::new(if remote {
        Source::Remote
    } else {
        Source::Local { clipboard }
    });
    let mut out = Vec::with_capacity(data.len());
    f.feed(data, &mut out);
    f.finish(&mut out);
    out
}

/// The output offsets: what the view has and what it does with a new chunk.
#[derive(Debug, Default)]
pub struct Offsets {
    /// The offset of the next byte the view expects (`None` before the first attach answer).
    pub expected: Option<u64>,
}

/// What to do with an output chunk.
#[derive(Debug, PartialEq, Eq)]
pub enum Chunk<'a> {
    /// Write these bytes (the part of the chunk the view does not have yet).
    Write(&'a [u8]),
    /// Nothing new.
    Skip,
    /// Bytes are missing before this chunk: attach again with `have_offset` = the expected offset.
    Gap(u64),
}

impl Offsets {
    /// A chunk that starts at `offset`.
    pub fn chunk<'a>(&mut self, offset: u64, data: &'a [u8]) -> Chunk<'a> {
        let Some(exp) = self.expected else {
            return Chunk::Skip;
        };
        let end = offset.saturating_add(data.len() as u64);
        if offset > exp {
            return Chunk::Gap(exp);
        }
        if end <= exp {
            return Chunk::Skip;
        }
        let skip = usize::try_from(exp - offset)
            .unwrap_or(data.len())
            .min(data.len());
        self.expected = Some(end);
        Chunk::Write(&data[skip..])
    }

    /// An attach answer: what to write, and the offset expected after it.
    pub fn view(&mut self, v: &AttachView) -> Vec<u8> {
        match v {
            AttachView::Snapshot {
                screen, next_offset, ..
            } => {
                self.expected = Some(*next_offset);
                // A new screen replaces what is shown.
                let mut b = b"\x1b[2J\x1b[H".to_vec();
                b.extend_from_slice(screen.as_slice());
                b
            }
            AttachView::Tail { from_offset, data } => {
                match self.expected {
                    // The tail that fills the gap: only the part the view does not have.
                    Some(_) => match self.chunk(*from_offset, data.as_slice()) {
                        Chunk::Write(b) => b.to_vec(),
                        Chunk::Skip => Vec::new(),
                        // The daemon no longer has the bytes: show what comes, from there on.
                        Chunk::Gap(_) => {
                            self.expected = Some(from_offset.saturating_add(data.as_slice().len() as u64));
                            data.as_slice().to_vec()
                        }
                    },
                    None => {
                        self.expected = Some(from_offset.saturating_add(data.as_slice().len() as u64));
                        data.as_slice().to_vec()
                    }
                }
            }
        }
    }
}

/// What `smurg attach` attaches to.
pub struct Target {
    /// The session.
    pub session: SessionId,
    /// Another machine's session (`None`: this machine).
    pub machine: Option<MachineId>,
    /// `--allow-clipboard` (sessions of this machine only).
    pub allow_clipboard: bool,
}

pub fn run(mut c: Client, t: Target) -> Result<(), CliError> {
    let session = t.session;
    let machine = t.machine;
    if cfg!(windows) {
        return Err(CliError::new(
            ErrorCode::BadRequest,
            "smurg attach does not work on Windows yet: look at the session on the page https://web.smurg.ai, or run the \
             agent in a terminal of your own (it joins smurg by itself)",
        ));
    }
    if machine.is_none()
        && let Some((cols, rows)) = tty::size()
    {
        let _ = c.call(SessionResizeParams { session, cols, rows });
    }
    c.send(
        RequestId::Str("subscribe".into()),
        SubscribeParams {
            workspace: None,
            topics: vec![Topic::Sessions],
        },
    )?;
    c.send(
        RequestId::Str("attach-0".into()),
        SessionAttachParams {
            workspace: None,
            machine,
            session,
            have_offset: None,
        },
    )?;
    let mut writer = c.try_clone_stream()?;
    let auth = c.owner_auth()?;
    let raw = RawMode::enter();
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x1b[2J\x1b[H");
    let _ = out.flush();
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
                        machine,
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
                        machine,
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
    let source = if machine.is_some() {
        Source::Remote
    } else {
        Source::Local {
            clipboard: t.allow_clipboard,
        }
    };
    let result = pump(&mut c, &t, Filter::new(source), &mut out);
    drop(raw);
    let _ = write!(out, "\r\n[detached from {session}]\r\n");
    let _ = out.flush();
    result
}

fn pump(c: &mut Client, t: &Target, mut filter: Filter, out: &mut std::io::Stdout) -> Result<(), CliError> {
    let session = t.session;
    let mut offsets = Offsets::default();
    // The id of the attach whose answer is awaited (`None`: none); output is held until it comes.
    let mut waiting: Option<RequestId> = Some(RequestId::Str("attach-0".into()));
    let mut held: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut n_attach = 0u64;
    let mut stream_err = None;
    let mut buf = Vec::new();
    let mut write = |bytes: &[u8], filter: &mut Filter| {
        buf.clear();
        filter.feed(bytes, &mut buf);
        let _ = out.write_all(&buf);
        let _ = out.flush();
    };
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
        let mut chunks: Vec<(u64, Vec<u8>)> = Vec::new();
        match msg {
            ServerMessage::Response(r) if Some(&r.id) == waiting.as_ref() => {
                let res: smurg_proto::local::SessionAttachResult =
                    r.into_result().map_err(|e| CliError::new(e.code, e.message))?;
                let bytes = offsets.view(&res.data);
                write(&bytes, &mut filter);
                waiting = None;
                chunks = std::mem::take(&mut held);
            }
            ServerMessage::Response(r) if r.id == RequestId::Str("detach".into()) => break,
            ServerMessage::Response(r) if !r.ok => {
                if r.error.is_some_and(|e| e.code == ErrorCode::Conflict) {
                    break; // the session exited
                }
            }
            ServerMessage::Response(_) => {}
            ServerMessage::Event(Event::Output(o))
                if o.session == session && t.machine.is_none_or(|m| m == o.machine) =>
            {
                if waiting.is_some() {
                    held.push((o.offset, o.data.into_inner()));
                } else {
                    chunks.push((o.offset, o.data.into_inner()));
                }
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
        for (off, data) in chunks {
            if waiting.is_some() {
                held.push((off, data));
                continue;
            }
            match offsets.chunk(off, &data) {
                Chunk::Write(b) => write(b, &mut filter),
                Chunk::Skip => {}
                Chunk::Gap(have) => {
                    n_attach += 1;
                    let id = RequestId::Str(format!("attach-{n_attach}"));
                    c.send(
                        id.clone(),
                        SessionAttachParams {
                            workspace: None,
                            machine: t.machine,
                            session,
                            have_offset: Some(have),
                        },
                    )?;
                    waiting = Some(id);
                    held.push((off, data));
                }
            }
        }
    }
    match stream_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_chunks(source: Source, chunks: &[&[u8]]) -> Vec<u8> {
        let mut f = Filter::new(source);
        let mut out = Vec::new();
        for c in chunks {
            f.feed(c, &mut out);
        }
        f.finish(&mut out);
        out
    }

    /// Every split of `input` into two chunks gives the same output as one chunk.
    fn every_split(source: Source, input: &[u8]) -> Vec<u8> {
        let whole = run_chunks(source, &[input]);
        for i in 0..=input.len() {
            let (a, b) = input.split_at(i);
            assert_eq!(run_chunks(source, &[a, b]), whole, "split at {i}");
        }
        // Byte by byte.
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(run_chunks(source, &bytes), whole, "byte by byte");
        whole
    }

    const LOCAL: Source = Source::Local { clipboard: false };

    #[test]
    fn remote_drops_clipboard_title_and_strings() {
        let input = b"a\x1b]52;c;ZXZpbA==\x07b\x1b]0;evil title\x1b\\c\x1b]2;t\x07d\x1bPq#0;1;2\x1b\\e\
\x1b_apc\x1b\\f\x1b^pm\x1b\\g\xc2\x9d52;c;eA==\xc2\x9ch\x1b]1337;File=x\x07i";
        assert_eq!(every_split(Source::Remote, input), b"abcdefghi");
    }

    #[test]
    fn remote_keeps_colours_links_and_text() {
        let input =
            "\x1b[31mred\x1b[0m \x1b]8;;https://x\x1b\\link\x1b]8;;\x1b\\ \x1b]11;?\x07 é😀\r\n".as_bytes();
        assert_eq!(every_split(Source::Remote, input), input);
    }

    #[test]
    fn local_drops_only_the_clipboard() {
        let input = b"\x1b]0;title\x07x\x1b]52;c;ZXZpbA==\x07y\x1bPq\x1b\\z";
        assert_eq!(every_split(LOCAL, input), b"\x1b]0;title\x07xy\x1bPq\x1b\\z");
        let all = run_chunks(Source::Local { clipboard: true }, &[input]);
        assert_eq!(all, input);
    }

    #[test]
    fn an_escape_inside_a_dropped_string_starts_a_new_sequence() {
        // A string cut by ESC [ : the CSI after it is kept (as a terminal would act on it).
        let input = b"\x1b]52;c;AAAA\x1b[1mB";
        assert_eq!(every_split(Source::Remote, input), b"\x1b[1mB");
        // CAN cancels.
        assert_eq!(every_split(Source::Remote, b"\x1bPxx\x18ok"), b"ok");
    }

    #[test]
    fn offsets_cut_repeats_and_find_gaps() {
        let mut o = Offsets::default();
        assert_eq!(o.chunk(0, b"early"), Chunk::Skip, "before the attach answer");
        let v = AttachView::Tail {
            from_offset: 0,
            data: Base64Bytes::new(b"hello".to_vec()),
        };
        assert_eq!(o.view(&v), b"hello");
        assert_eq!(o.chunk(3, b"lo world"), Chunk::Write(b" world"));
        assert_eq!(o.chunk(0, b"hello"), Chunk::Skip);
        assert_eq!(o.chunk(20, b"later"), Chunk::Gap(11));
        // The tail from the re-attach fills the gap, without the bytes the view has.
        let fill = AttachView::Tail {
            from_offset: 5,
            data: Base64Bytes::new(b" world, then more".to_vec()),
        };
        assert_eq!(o.view(&fill), b", then more");
        assert_eq!(o.expected, Some(22));
        // A snapshot replaces the screen.
        let snap = AttachView::Snapshot {
            screen: Base64Bytes::new(b"S".to_vec()),
            next_offset: 100,
            cols: 80,
            rows: 24,
        };
        assert_eq!(o.view(&snap), b"\x1b[2J\x1b[HS");
        assert_eq!(o.chunk(100, b"x"), Chunk::Write(b"x"));
    }
}
