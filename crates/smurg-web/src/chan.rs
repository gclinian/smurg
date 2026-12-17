//! One Noise channel with another machine (section 6): who starts, the handshake, the records, and
//! trying again. What the messages mean is the caller's.

use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::noise::{Channel, Handshake, Side, StaticKeypair};
use smurg_proto::peer::Wire;

/// A handshake (or the hello after it) must finish within this, in ms.
const HANDSHAKE_MS: u64 = 10_000;
/// The longest wait between two dials, in ms.
const MAX_BACKOFF_MS: u64 = 30_000;
/// The largest message before the other side's hello was accepted.
pub(crate) const MAX_PRE_HELLO: usize = 256 * 1024;

/// What happened on a channel.
pub(crate) enum ChanEv {
    /// It is up, and its key is the machine's.
    Up,
    /// A message.
    Msg(Vec<u8>),
    /// It was up, or coming up, and is gone.
    Down,
}

enum State {
    Idle,
    Hs { hs: Box<Handshake>, deadline: u64 },
    Up { ch: Box<Channel>, deadline: Option<u64> },
}

/// The channel with one machine.
pub(crate) struct Chan {
    me: MachineId,
    peer: MachineId,
    room: WorkspaceId,
    state: State,
    backoff: u64,
    next_dial: u64,
    last_stray: u64,
}

/// What one step did: frame payloads to send to the machine, and what happened.
#[derive(Default)]
pub(crate) struct Step {
    pub send: Vec<Vec<u8>>,
    pub evs: Vec<ChanEv>,
}

impl Step {
    fn wire(&mut self, w: Wire<'_>) {
        self.send.push(w.encode());
    }
}

impl Chan {
    pub(crate) fn new(me: MachineId, peer: MachineId, room: WorkspaceId) -> Self {
        Chan {
            me,
            peer,
            room,
            state: State::Idle,
            backoff: 1000,
            next_dial: 0,
            last_stray: 0,
        }
    }

    /// The machine's key, once the channel is up.
    pub(crate) fn key(&self) -> Option<[u8; 32]> {
        match &self.state {
            State::Up { ch, .. } => Some(ch.remote_static()),
            _ => None,
        }
    }

    /// The other side's hello was accepted: no deadline any more, and messages up to `max` bytes.
    pub(crate) fn ready(&mut self, max: usize) {
        self.backoff = 1000;
        if let State::Up { ch, deadline } = &mut self.state {
            ch.set_max_message(max);
            *deadline = None;
        }
    }

    /// Tries at the next tick.
    pub(crate) fn dial_now(&mut self) {
        self.next_dial = 0;
        self.backoff = 1000;
    }

    /// Timers; `dial` says whether a channel with this machine is wanted.
    pub(crate) fn tick(&mut self, now: u64, kp: &StaticKeypair, dial: bool) -> Step {
        let mut s = Step::default();
        match &self.state {
            State::Idle if dial && now >= self.next_dial => self.dial(now, kp, &mut s),
            State::Hs { deadline, .. }
            | State::Up {
                deadline: Some(deadline),
                ..
            } if now >= *deadline => {
                self.redial_later(now);
                self.close(&mut s);
            }
            _ => {}
        }
        s
    }

    fn redial_later(&mut self, now: u64) {
        self.next_dial = now + self.backoff;
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF_MS);
    }

    fn dial(&mut self, now: u64, kp: &StaticKeypair, s: &mut Step) {
        self.redial_later(now);
        if Side::between(&self.me, &self.peer) == Side::Responder {
            // The lower machine id starts the handshake; ask it to.
            s.wire(Wire::Connect);
            return;
        }
        let Ok(mut hs) = Handshake::initiator(kp, &self.room) else {
            return;
        };
        let Ok(m1) = hs.write_message() else { return };
        self.state = State::Hs {
            hs: Box::new(hs),
            deadline: now + HANDSHAKE_MS,
        };
        s.wire(Wire::HandshakeStart(&m1));
    }

    /// Ends the channel and tells the machine.
    pub(crate) fn close(&mut self, s: &mut Step) {
        if self.drop_it(s) {
            s.wire(Wire::Close);
        }
    }

    /// Ends the channel without a word (the machine is gone). True when there was one.
    pub(crate) fn drop_it(&mut self, s: &mut Step) -> bool {
        if matches!(self.state, State::Idle) {
            return false;
        }
        self.state = State::Idle;
        s.evs.push(ChanEv::Down);
        true
    }

    /// A frame payload from the machine.
    pub(crate) fn frame(&mut self, now: u64, kp: &StaticKeypair, payload: &[u8]) -> Step {
        let mut s = Step::default();
        let Ok(w) = Wire::decode(payload) else {
            self.close(&mut s);
            return s;
        };
        match w {
            Wire::HandshakeStart(m) => {
                if Side::between(&self.me, &self.peer) != Side::Responder {
                    return s;
                }
                self.drop_it(&mut s);
                let Ok(mut hs) = Handshake::responder(kp, &self.room) else {
                    return s;
                };
                if hs.read_message(m).is_err() {
                    s.wire(Wire::Close);
                    return s;
                }
                let Ok(m2) = hs.write_message() else { return s };
                self.state = State::Hs {
                    hs: Box::new(hs),
                    deadline: now + HANDSHAKE_MS,
                };
                s.wire(Wire::Handshake(&m2));
            }
            // Nobody joins a workspace through a browser.
            Wire::JoinStart { .. } => s.wire(Wire::Close),
            Wire::Handshake(m) => self.go_on(now, m, &mut s),
            Wire::Record(r) => match &mut self.state {
                State::Up { ch, .. } => match ch.open(r) {
                    Ok(None) => {}
                    Ok(Some(bytes)) => s.evs.push(ChanEv::Msg(bytes)),
                    Err(_) => self.close(&mut s),
                },
                // The machine thinks a channel is up: say it is not, at most once a second.
                _ if now >= self.last_stray + 1000 => {
                    self.last_stray = now;
                    s.wire(Wire::Close);
                }
                _ => {}
            },
            Wire::Close => {
                if self.drop_it(&mut s) {
                    self.redial_later(now);
                }
            }
            Wire::Connect => {
                if Side::between(&self.me, &self.peer) == Side::Initiator
                    && !matches!(self.state, State::Hs { .. })
                {
                    self.drop_it(&mut s);
                    self.backoff = 1000;
                    self.dial(now, kp, &mut s);
                }
            }
        }
        s
    }

    fn go_on(&mut self, now: u64, m: &[u8], s: &mut Step) {
        let State::Hs { hs, .. } = &mut self.state else {
            return;
        };
        let mut ok = hs.read_message(m).is_ok();
        if ok && hs.is_my_turn() {
            match hs.write_message() {
                Ok(m3) => s.wire(Wire::Handshake(&m3)),
                Err(_) => ok = false,
            }
        }
        if !ok {
            self.redial_later(now);
            self.close(s);
            return;
        }
        if !hs.is_finished() {
            return;
        }
        let State::Hs { hs, .. } = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        let up = hs.into_channel().ok().filter(|ch| {
            // The relay says which machine sent the frames; the key must be that machine's.
            ch.remote_machine_id() == self.peer
        });
        match up {
            Some(mut ch) => {
                ch.set_max_message(MAX_PRE_HELLO);
                self.state = State::Up {
                    ch: Box::new(ch),
                    deadline: Some(now + 2 * HANDSHAKE_MS),
                };
                s.evs.push(ChanEv::Up);
            }
            None => {
                self.redial_later(now);
                s.evs.push(ChanEv::Down);
                s.wire(Wire::Close);
            }
        }
    }

    /// Seals a message; the frame payloads to send, or `None` when there is no channel or the message
    /// is too large.
    pub(crate) fn seal(&mut self, message: &[u8]) -> Option<Vec<Vec<u8>>> {
        let State::Up { ch, .. } = &mut self.state else {
            return None;
        };
        let records = ch.seal(message).ok()?;
        Some(records.iter().map(|r| Wire::Record(r).encode()).collect())
    }
}
