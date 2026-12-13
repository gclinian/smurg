//! One terminal: a PTY (`portable-pty`) with its program, the output stream with byte offsets, the last
//! 2 MiB raw, a `vt100` screen with 5000 lines of scrollback, coalesced output (5 ms or 64 KiB), input,
//! resize, exit detection and signals to the process group the daemon spawned (section 7).
//!
//! Blocking PTY calls run on dedicated threads (reader, writer, waiter); the async side only sees
//! channels.

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use rustix::process::{Pid, Signal, kill_process_group};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot};

/// The raw output kept for `Attach` tails: 2 MiB.
pub const RAW_TAIL_BYTES: usize = 2 * 1024 * 1024;
/// Lines of scrollback in the screen model.
pub const SCROLLBACK_LINES: usize = 5000;
/// The largest coalesced output chunk: 64 KiB.
pub const MAX_CHUNK: usize = 64 * 1024;

/// What to run.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// The program (resolved on the `PATH` of `env`).
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The working directory; must exist.
    pub cwd: PathBuf,
    /// The whole environment.
    pub env: Vec<(String, String)>,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// A piece of output with the offset of its first byte.
#[derive(Debug)]
pub struct Chunk {
    /// The offset of `data[0]`.
    pub offset: u64,
    /// The bytes.
    pub data: Vec<u8>,
}

/// How the program ended.
#[derive(Debug, Clone)]
pub struct ExitInfo {
    /// The exit code (0 when killed by a signal).
    pub code: u32,
    /// The signal name, when killed by one.
    pub signal: Option<String>,
}

/// What `attach` answers.
pub enum AttachData {
    /// The screen as escape sequences; output continues at `next_offset`.
    Snapshot {
        /// The screen.
        screen: Vec<u8>,
        /// The next offset.
        next_offset: u64,
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// The bytes since `from_offset`.
    Tail {
        /// The first offset.
        from_offset: u64,
        /// The bytes.
        data: Vec<u8>,
    },
}

struct Term {
    parser: vt100::Parser,
    tail: VecDeque<u8>,
    /// The offset of `tail[0]`.
    tail_start: u64,
    /// The offset of the next byte.
    next: u64,
    last_output: Instant,
    queries: crate::termq::Scanner,
}

/// A running (or ended) terminal.
pub struct Pty {
    term: Mutex<Term>,
    out: broadcast::Sender<Arc<Chunk>>,
    input: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    /// `None` for a registered session ([`Pty::detached`]): there is no terminal.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    pid: Option<u32>,
    exited: Arc<AtomicBool>,
    /// A registered session only: fires the exit receiver once ([`Pty::end_detached`]).
    detached_exit: Mutex<Option<oneshot::Sender<ExitInfo>>>,
    detached: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(20, 500), rows.clamp(5, 200))
}

fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v).unwrap_or(std::num::NonZeroU16::MIN)
}

impl Pty {
    /// Starts the program on a new PTY. Returns the terminal and a receiver that fires once when the
    /// program has exited.
    pub fn spawn(
        spec: SpawnSpec,
        coalesce: Duration,
    ) -> std::io::Result<(Arc<Pty>, oneshot::Receiver<ExitInfo>)> {
        if !spec.cwd.is_dir() {
            return Err(std::io::Error::other(format!(
                "the folder {} does not exist",
                spec.cwd.display()
            )));
        }
        let (cols, rows) = clamp_size(spec.cols, spec.rows);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(ioe)?;
        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        cmd.cwd(&spec.cwd);
        cmd.env_clear();
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = pair.slave.spawn_command(cmd).map_err(ioe)?;
        drop(pair.slave);
        let master = pair.master;
        let mut reader = master.try_clone_reader().map_err(ioe)?;
        let mut writer = master.take_writer().map_err(ioe)?;
        let pid = child.process_id();

        let (out, _) = broadcast::channel(1024);
        let exited = Arc::new(AtomicBool::new(false));
        let (in_tx, in_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let pty = Arc::new(Pty {
            term: Mutex::new(Term {
                parser: vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK_LINES),
                tail: VecDeque::new(),
                tail_start: 0,
                next: 0,
                last_output: Instant::now(),
                queries: crate::termq::Scanner::default(),
            }),
            out,
            input: Mutex::new(Some(in_tx)),
            master: Mutex::new(Some(master)),
            pid,
            exited: exited.clone(),
            detached_exit: Mutex::new(None),
            detached: false,
        });

        // Reader thread: PTY bytes to the coalescer.
        let (raw_tx, mut raw_rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::Builder::new()
            .name("smurg-pty-read".into())
            .spawn(move || {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if raw_tx.blocking_send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        // EIO once the program and its children have closed the terminal.
                        Err(_) => break,
                    }
                }
            })?;

        // Coalescer: at most 5 ms or 64 KiB per chunk.
        let weak = Arc::downgrade(&pty);
        tokio::spawn(async move {
            while let Some(first) = raw_rx.recv().await {
                let mut data = first;
                let deadline = tokio::time::Instant::now() + coalesce;
                while data.len() < MAX_CHUNK {
                    match tokio::time::timeout_at(deadline, raw_rx.recv()).await {
                        Ok(Some(more)) => data.extend_from_slice(&more),
                        Ok(None) | Err(_) => break,
                    }
                }
                let Some(pty) = weak.upgrade() else { break };
                for piece in data.chunks(MAX_CHUNK) {
                    pty.commit(piece);
                }
            }
        });

        // Writer thread: input bytes to the PTY, in order.
        std::thread::Builder::new()
            .name("smurg-pty-write".into())
            .spawn(move || {
                while let Ok(bytes) = in_rx.recv() {
                    if writer.write_all(&bytes).and_then(|_| writer.flush()).is_err() {
                        break;
                    }
                }
            })?;

        // Waiter thread: the exit of the program.
        let (exit_tx, exit_rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("smurg-pty-wait".into())
            .spawn(move || {
                let info = match child.wait() {
                    Ok(st) => ExitInfo {
                        code: st.exit_code(),
                        signal: st.signal().map(|s| s.to_string()),
                    },
                    Err(_) => ExitInfo {
                        code: 0,
                        signal: None,
                    },
                };
                exited.store(true, Ordering::SeqCst);
                let _ = exit_tx.send(info);
            })?;

        Ok((pty, exit_rx))
    }

    /// The stand-in for the terminal of a registered session: a Claude Code that its person started,
    /// with process id `pid`. There is no terminal: nothing is read, written or drawn, `resize` fails,
    /// and [`Pty::close`] sends no signal (the process is not the daemon's): it only ends the session
    /// here, which fires the receiver. [`Pty::end_detached`] does the same when the process is gone.
    pub fn detached(pid: u32) -> (Arc<Pty>, oneshot::Receiver<ExitInfo>) {
        let (out, _) = broadcast::channel(1);
        let (exit_tx, exit_rx) = oneshot::channel();
        let pty = Arc::new(Pty {
            term: Mutex::new(Term {
                parser: vt100::Parser::new(nz(5), nz(20), 0),
                tail: VecDeque::new(),
                tail_start: 0,
                next: 0,
                last_output: Instant::now(),
                queries: crate::termq::Scanner::default(),
            }),
            out,
            input: Mutex::new(None),
            master: Mutex::new(None),
            pid: Some(pid),
            exited: Arc::new(AtomicBool::new(false)),
            detached_exit: Mutex::new(Some(exit_tx)),
            detached: true,
        });
        (pty, exit_rx)
    }

    /// True for the stand-in of a registered session ([`Pty::detached`]).
    pub fn is_detached(&self) -> bool {
        self.detached
    }

    /// Ends a registered session here (its process is left alone). Does nothing for a real terminal
    /// or a second time.
    pub fn end_detached(&self) {
        if !self.detached {
            return;
        }
        if let Some(tx) = lock(&self.detached_exit).take() {
            self.exited.store(true, Ordering::SeqCst);
            let _ = tx.send(ExitInfo {
                code: 0,
                signal: None,
            });
        }
    }

    /// True while the process of a registered session exists (`kill(pid, 0)`; a process of another
    /// user that took the number counts as gone). Always true for a real terminal.
    pub fn detached_process_lives(&self) -> bool {
        if !self.detached {
            return true;
        }
        let Some(pid) = self
            .pid
            .and_then(|p| i32::try_from(p).ok())
            .and_then(Pid::from_raw)
        else {
            return false;
        };
        rustix::process::test_kill_process(pid).is_ok()
    }

    fn commit(&self, data: &[u8]) {
        let mut t = lock(&self.term);
        let queries = t.queries.feed(data);
        let mut answers = Vec::new();
        // The daemon always answers: the app's terminal swallows these queries on purpose, and a
        // viewer that answered too would only repeat what the program already got.
        if queries.is_empty() {
            t.parser.process(data);
        } else {
            // Answer from the screen as it is right after each query.
            let mut from = 0;
            for (end, q) in queries {
                t.parser.process(&data[from..end]);
                from = end;
                answers.extend(crate::termq::answer(q, t.parser.screen().cursor_position()));
            }
            t.parser.process(&data[from..]);
        }
        t.tail.extend(data.iter().copied());
        if t.tail.len() > RAW_TAIL_BYTES {
            let drop = t.tail.len() - RAW_TAIL_BYTES;
            t.tail.drain(..drop);
            t.tail_start += drop as u64;
        }
        let offset = t.next;
        t.next += data.len() as u64;
        t.last_output = Instant::now();
        let _ = self.out.send(Arc::new(Chunk {
            offset,
            data: data.to_vec(),
        }));
        drop(t);
        if !answers.is_empty() {
            self.write(answers);
        }
    }

    /// The terminal size now (columns, rows).
    pub fn size(&self) -> (u16, u16) {
        let t = lock(&self.term);
        let (rows, cols) = t.parser.screen().size();
        (cols.get(), rows.get())
    }

    /// The snapshot (or the tail since `have_offset`) and a receiver of the output that follows it,
    /// taken atomically: nothing is lost or repeated between them.
    pub fn attach(&self, have_offset: Option<u64>) -> (AttachData, broadcast::Receiver<Arc<Chunk>>) {
        let t = lock(&self.term);
        let rx = self.out.subscribe();
        if let Some(h) = have_offset
            && h >= t.tail_start
            && h <= t.next
        {
            let skip = (h - t.tail_start) as usize;
            let data: Vec<u8> = t.tail.iter().skip(skip).copied().collect();
            return (AttachData::Tail { from_offset: h, data }, rx);
        }
        let (rows, cols) = t.parser.screen().size();
        (
            AttachData::Snapshot {
                screen: snapshot(t.parser.screen()),
                next_offset: t.next,
                cols: cols.get(),
                rows: rows.get(),
            },
            rx,
        )
    }

    /// The visible screen as plain text (tests and diagnostics).
    pub fn screen_text(&self) -> String {
        lock(&self.term).parser.screen().contents()
    }

    /// True when the screen shows the agent's input box with nothing in it
    /// ([`crate::termq::prompt_is_empty`]).
    pub fn prompt_is_empty(&self, agent: smurg_proto::types::AgentKind) -> bool {
        let term = lock(&self.term);
        let screen = term.parser.screen();
        let rows: Vec<String> = screen.rows(0, screen.size().1.get()).collect();
        crate::termq::prompt_is_empty(agent, &rows)
    }

    /// True when the program turned on bracketed paste.
    pub fn bracketed_paste(&self) -> bool {
        lock(&self.term).parser.screen().bracketed_paste()
    }

    /// When output last arrived.
    pub fn last_output(&self) -> Instant {
        lock(&self.term).last_output
    }

    /// The offset of the next output byte.
    pub fn next_offset(&self) -> u64 {
        lock(&self.term).next
    }

    /// Writes bytes to the program, in order with every earlier write.
    pub fn write(&self, bytes: Vec<u8>) -> bool {
        match lock(&self.input).as_ref() {
            Some(tx) => tx.send(bytes).is_ok(),
            None => false,
        }
    }

    /// Sets the terminal size.
    pub fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        let (cols, rows) = clamp_size(cols, rows);
        let master = lock(&self.master);
        let Some(master) = master.as_ref() else {
            return Err(std::io::Error::other("this session has no terminal here"));
        };
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        lock(&self.term).parser.set_size(nz(rows), nz(cols));
        Ok(())
    }

    /// The program's process id (it leads its own session and process group).
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// True once the program has exited.
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Ends the program: `SIGHUP` to the process group the daemon spawned (the program is a session
    /// leader, so its group id is its pid), then `SIGTERM` after 2 s and `SIGKILL` after 5 s while it
    /// still runs. Never signals after the program was reaped.
    ///
    /// A registered session is only ended here; its process gets no signal.
    pub fn close(self: &Arc<Self>) {
        if self.detached {
            self.end_detached();
            return;
        }
        if !self.signal(Signal::HUP) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !me.signal(Signal::TERM) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
            me.signal(Signal::KILL);
        });
    }

    fn signal(&self, sig: Signal) -> bool {
        if self.detached || self.has_exited() {
            return false;
        }
        let Some(pid) = self
            .pid
            .and_then(|p| i32::try_from(p).ok())
            .and_then(Pid::from_raw)
        else {
            return false;
        };
        kill_process_group(pid, sig).is_ok()
    }

    /// Stops taking input (after exit).
    pub fn close_input(&self) {
        lock(&self.input).take();
    }
}

/// The screen as escape sequences: the scrollback and the visible rows as plain lines (so a viewer's own
/// scrollback fills), then the visible screen and the input modes drawn exactly.
fn snapshot(screen: &vt100::Screen) -> Vec<u8> {
    let mut s = String::new();
    if !screen.alternate_screen() && screen.scrollback_len() > 0 {
        let mut lines = String::new();
        let mut state = vt100::capture::BasicFormattedCaptureState::new();
        let _ = screen.write_contents_formatted_basic(
            &mut lines,
            vt100::capture::BasicFormattedCaptureRange::Full(&mut state),
        );
        s.push_str("\x1b[0m\x1b[H\x1b[2J");
        s.push_str(&lines.replace('\n', "\r\n"));
        s.push_str("\x1b[0m\r\n");
    }
    s.push_str(&screen.state_formatted());
    s.into_bytes()
}

fn ioe(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}
