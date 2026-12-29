//! One room socket at the relay (section 5): the proof of the key, who is there, pings, and trying again.

use crate::chan::{Chan, Step};
use crate::node::{Cx, Out};
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::relay::{
    BYE_NOT_A_MEMBER, BYE_REPLACED, BYE_SHARING_STOPPED, BYE_UNAUTHORIZED, Bytes32, MachineMsg, RelayMsg,
    admission_mac, decode_frame, encode_frame,
};
use std::collections::BTreeMap;

/// A `ping` is sent this often, in ms.
const PING_MS: u64 = 20_000;
/// No answer to a ping for this long: the socket is dead.
const PONG_MS: u64 = 15_000;
const MAX_BACKOFF_MS: u64 = 30_000;

/// What a room's socket did.
pub(crate) enum RoomEv {
    /// The room let this machine in; the machines there are in `present`.
    Online,
    /// A machine came.
    Came(MachineId),
    /// A machine went, or the relay cannot reach it.
    Gone(MachineId),
    /// The same key came in another tab.
    Replaced,
    /// The relay may not know the login any more.
    Login,
}

/// The channel with a machine in the room, and what its messages built up (`P`).
pub(crate) struct Peer<P> {
    pub chan: Chan,
    /// This machine's hello went out on the channel that is up.
    pub greeted: bool,
    /// Set once the other side's hello was accepted.
    pub link: Option<P>,
}

pub(crate) struct Room<P> {
    /// The room's id: the workspace, or the own room of the account.
    pub id: WorkspaceId,
    path: String,
    sock: Option<u32>,
    pub online: bool,
    pub error: Option<String>,
    /// The relay said that the owner's plan does not share the workspace now.
    pub unshared: bool,
    /// The machines there, and whether each is of the account that claimed the workspace.
    pub present: BTreeMap<MachineId, bool>,
    pub peers: BTreeMap<MachineId, Peer<P>>,
    backoff: u64,
    retry_at: u64,
    opened_at: u64,
    next_ping: u64,
    ping_open: Option<u64>,
    /// No socket is kept (the workspace is gone, or the key is used in another tab).
    pub stopped: bool,
}

impl<P> Room<P> {
    pub(crate) fn new(id: WorkspaceId, path: String) -> Self {
        Room {
            id,
            path,
            sock: None,
            online: false,
            error: None,
            unshared: false,
            present: BTreeMap::new(),
            peers: BTreeMap::new(),
            backoff: 1000,
            retry_at: 0,
            opened_at: 0,
            next_ping: 0,
            ping_open: None,
            stopped: false,
        }
    }

    pub(crate) fn is(&self, sock: u32) -> bool {
        self.sock == Some(sock)
    }

    /// Opens the socket when it is time, pings, and gives up a dead one. True when the socket was given
    /// up: the caller ends the channels ([`Room::closed`] was run).
    pub(crate) fn tick(&mut self, cx: &mut Cx) -> bool {
        let now = cx.now;
        match self.sock {
            None if !self.stopped && now >= self.retry_at => {
                let sock = cx.sock_number();
                self.sock = Some(sock);
                self.opened_at = now;
                // Also bounds how long the relay may take to let this machine in.
                self.ping_open = Some(now + PONG_MS);
                self.next_ping = now + PING_MS;
                cx.out.push(Out::Open {
                    sock,
                    path: self.path.clone(),
                });
                false
            }
            Some(sock) if self.ping_open.is_some_and(|t| now >= t) => {
                cx.out.push(Out::Close { sock });
                self.error = Some("the relay did not answer".into());
                self.closed(cx);
                true
            }
            Some(sock) if self.online && now >= self.next_ping => {
                self.next_ping = now + PING_MS;
                self.ping_open = Some(now + PONG_MS);
                if let Ok(text) = MachineMsg::Ping.to_json() {
                    cx.out.push(Out::Text { sock, text });
                }
                false
            }
            _ => false,
        }
    }

    /// Tries again at once (the browser is back online, or the page came to the front).
    pub(crate) fn wake(&mut self) {
        self.retry_at = 0;
        self.backoff = 1000;
        self.next_ping = 0;
    }

    /// The socket is gone.
    pub(crate) fn closed(&mut self, cx: &mut Cx) {
        if self.online && cx.now > self.opened_at + 30_000 {
            self.backoff = 1000;
        }
        self.sock = None;
        self.online = false;
        self.ping_open = None;
        self.present.clear();
        self.retry_at = self.retry_at.max(cx.now + cx.jitter(self.backoff));
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF_MS);
    }

    /// Closes the socket and keeps none.
    pub(crate) fn stop(&mut self, cx: &mut Cx) {
        self.stopped = true;
        self.online = false;
        self.present.clear();
        if let Some(sock) = self.sock.take() {
            cx.out.push(Out::Close { sock });
        }
    }

    /// A text message of the relay.
    pub(crate) fn text(&mut self, cx: &mut Cx, text: &str) -> Option<RoomEv> {
        self.ping_open = None;
        match RelayMsg::from_json(text).ok()? {
            RelayMsg::Challenge { relay_key, nonce } => {
                let mac = admission_mac(
                    &cx.keys.private,
                    &relay_key.0,
                    &self.id,
                    &nonce.0,
                    &cx.keys.public,
                    &relay_key.0,
                )
                .ok()?;
                let text = MachineMsg::Prove { mac: Bytes32(mac) }.to_json().ok()?;
                cx.out.push(Out::Text {
                    sock: self.sock?,
                    text,
                });
                None
            }
            RelayMsg::Hello { peers, .. } => {
                self.online = true;
                self.error = None;
                self.unshared = false;
                self.present = peers
                    .into_iter()
                    .filter(|p| p.machine != cx.me)
                    .map(|p| (p.machine, p.owner))
                    .collect();
                Some(RoomEv::Online)
            }
            RelayMsg::PeerOnline { machine, owner, .. } if machine != cx.me => {
                self.present.insert(machine, owner);
                Some(RoomEv::Came(machine))
            }
            RelayMsg::PeerOffline { machine } => {
                self.present.remove(&machine);
                Some(RoomEv::Gone(machine))
            }
            RelayMsg::Unreachable { machine } => Some(RoomEv::Gone(machine)),
            RelayMsg::Bye { code, reason } => {
                self.error = Some(format!("the relay closed the room ({code}: {reason})"));
                match code {
                    BYE_REPLACED => Some(RoomEv::Replaced),
                    BYE_UNAUTHORIZED => {
                        self.retry_at = cx.now + 30_000;
                        Some(RoomEv::Login)
                    }
                    BYE_SHARING_STOPPED | BYE_NOT_A_MEMBER => {
                        self.unshared = code == BYE_SHARING_STOPPED;
                        self.retry_at = cx.now + 60_000;
                        None
                    }
                    _ => {
                        self.retry_at = cx.now + 5_000;
                        None
                    }
                }
            }
            _ => None,
        }
    }

    /// Sends frame payloads to a machine.
    pub(crate) fn send(&self, cx: &mut Cx, to: &MachineId, payloads: Vec<Vec<u8>>) {
        let Some(sock) = self.sock else { return };
        for p in payloads {
            if let Ok(data) = encode_frame(to, &p) {
                cx.out.push(Out::Binary { sock, data });
            }
        }
    }

    /// The channel state of a machine that is in the room.
    pub(crate) fn peer(&mut self, cx: &Cx, m: MachineId) -> Option<&mut Peer<P>> {
        if !self.present.contains_key(&m) {
            return None;
        }
        Some(self.peers.entry(m).or_insert_with(|| Peer {
            chan: Chan::new(cx.me, m, self.id),
            greeted: false,
            link: None,
        }))
    }

    /// A binary message: the machine it is from, and what its channel did.
    pub(crate) fn binary(&mut self, cx: &mut Cx, data: &[u8]) -> Option<(MachineId, Step)> {
        self.ping_open = None;
        let (src, payload) = decode_frame(data).ok()?;
        if src == cx.me {
            return None;
        }
        let mut step = self.peer(cx, src)?.chan.frame(cx.now, &cx.keys, payload);
        let send = std::mem::take(&mut step.send);
        self.send(cx, &src, send);
        Some((src, step))
    }

    /// Runs `f` on the channel of a machine and sends what it has to say; the rest is the caller's.
    pub(crate) fn step(
        &mut self,
        cx: &mut Cx,
        m: &MachineId,
        f: impl FnOnce(&mut Chan, &Cx) -> Step,
    ) -> Step {
        let Some(p) = self.peers.get_mut(m) else {
            return Step::default();
        };
        let mut s = f(&mut p.chan, cx);
        let send = std::mem::take(&mut s.send);
        self.send(cx, m, send);
        s
    }

    /// Seals a message for a machine and sends it. False without a channel.
    pub(crate) fn say(&mut self, cx: &mut Cx, m: &MachineId, message: &[u8]) -> bool {
        match self.peers.get_mut(m).and_then(|p| p.chan.seal(message)) {
            Some(frames) => {
                self.send(cx, m, frames);
                true
            }
            None => false,
        }
    }

    /// The accepted link with a machine.
    pub(crate) fn link(&mut self, m: &MachineId) -> Option<&mut P> {
        self.peers.get_mut(m).and_then(|p| p.link.as_mut())
    }
}
