//! One workspace's room (DESIGN.md section 5): who is connected, presence, and the routing of binary
//! frames between machines.
//!
//! Only sockets that proved their machine key ([`crate::admission`]) are in a room; a socket that is
//! still waiting for its proof is not a member, gets no presence and sends nothing anywhere.
//!
//! The room does no I/O. Every call returns a list of [`Effect`]s that the shell executes in order
//! (send a text or binary frame, close a socket). The room's whole state is the set of accepted
//! connections and their [`Attachment`]s, so a shell that loses its memory (a Cloudflare Durable Object
//! that hibernates) rebuilds the room with [`Room::from_connections`].

use crate::admission::SocketState;
use serde::{Deserialize, Serialize};
use smurg_proto::ids::{MachineId, UserId};
use smurg_proto::relay::{
    BYE_ACCOUNT_FULL, BYE_BAD_FRAME, BYE_REPLACED, BYE_ROOM_FULL, MAX_FRAME_BYTES, MAX_MACHINES_PER_ACCOUNT,
    MAX_MACHINES_PER_ROOM, MachineMsg, PeerPresence, RelayMsg, decode_frame, rewrite_frame,
};
use std::collections::BTreeMap;

/// The shell's handle of one socket. The shell chooses it (a counter, or a random number stored in the
/// socket's attachment) and must never reuse a value while the room may still know it.
pub type ConnId = u64;

/// What the room keeps about one accepted connection. Small and serializable: a Durable Object stores
/// it as the socket's attachment and hands it back to [`Room::from_connections`] after hibernation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The shell's handle of the socket.
    pub conn: ConnId,
    /// The account the socket logged in with.
    pub user: UserId,
    /// The machine id it connected with.
    pub machine: MachineId,
    /// True when `user` is the account that claimed the workspace.
    pub owner: bool,
}

impl Attachment {
    fn presence(&self) -> PeerPresence {
        PeerPresence {
            machine: self.machine,
            user: self.user.clone(),
            owner: self.owner,
        }
    }
}

/// A frame to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A JSON control message (text frame).
    Text(String),
    /// A binary frame.
    Binary(Vec<u8>),
}

/// One thing the shell must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Send a frame on a socket.
    Send {
        /// The socket.
        conn: ConnId,
        /// The frame.
        frame: Frame,
    },
    /// Close a socket with a WebSocket close code (always after its `bye` was sent).
    Close {
        /// The socket.
        conn: ConnId,
        /// The close code (the `BYE_*` constants).
        code: u16,
        /// The reason (short, ASCII).
        reason: String,
    },
}

/// The result of [`Room::connect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    /// `Some` when the socket was accepted: the shell stores it with the socket (a Durable Object
    /// serializes it as the socket's attachment). `None` when the socket was refused; the effects then
    /// send it a `bye` and close it.
    pub accepted: Option<Attachment>,
    /// What to do, in order.
    pub effects: Vec<Effect>,
}

/// One workspace's room.
#[derive(Debug, Clone)]
pub struct Room {
    owner_user: UserId,
    conns: BTreeMap<ConnId, Attachment>,
    by_machine: BTreeMap<MachineId, ConnId>,
}

fn text(conn: ConnId, msg: &RelayMsg) -> Effect {
    // RelayMsg serialization cannot fail (plain strings, numbers and ids); an empty frame is never
    // produced in practice, and would only make the peer drop a malformed message.
    Effect::Send {
        conn,
        frame: Frame::Text(msg.to_json().unwrap_or_default()),
    }
}

fn bye(conn: ConnId, code: u16, reason: &str) -> [Effect; 2] {
    [
        text(
            conn,
            &RelayMsg::Bye {
                code,
                reason: reason.to_string(),
            },
        ),
        Effect::Close {
            conn,
            code,
            reason: reason.to_string(),
        },
    ]
}

impl Room {
    /// An empty room of a workspace claimed by `owner_user`.
    pub fn new(owner_user: UserId) -> Self {
        Room {
            owner_user,
            conns: BTreeMap::new(),
            by_machine: BTreeMap::new(),
        }
    }

    /// Rebuilds a room from the attachments of its open sockets (after a Durable Object woke from
    /// hibernation). Sends nothing. When two attachments name the same machine (which the room never
    /// produces) the one with the higher `conn` wins and the other is returned in the second value, so
    /// the shell can close it. The `owner` flag is recomputed from `owner_user`.
    pub fn from_connections(
        owner_user: UserId,
        attachments: impl IntoIterator<Item = Attachment>,
    ) -> (Self, Vec<ConnId>) {
        let mut room = Room::new(owner_user);
        let mut stale = Vec::new();
        let mut all: Vec<Attachment> = attachments.into_iter().collect();
        all.sort_by_key(|a| a.conn);
        for mut a in all {
            a.owner = a.user == room.owner_user;
            if let Some(old) = room.by_machine.insert(a.machine, a.conn) {
                room.conns.remove(&old);
                stale.push(old);
            }
            room.conns.insert(a.conn, a);
        }
        (room, stale)
    }

    /// [`Room::from_connections`] over what the shell stores per socket: only
    /// [`SocketState::Member`] sockets are members; pending and gone sockets are skipped (a pending
    /// socket's timer is the shell's, from its [`crate::admission::PendingProof::deadline_ms`]).
    pub fn from_sockets(
        owner_user: UserId,
        sockets: impl IntoIterator<Item = SocketState>,
    ) -> (Self, Vec<ConnId>) {
        Room::from_connections(
            owner_user,
            sockets.into_iter().filter_map(|s| match s {
                SocketState::Member(a) => Some(a),
                SocketState::Pending(_) | SocketState::Gone => None,
            }),
        )
    }

    /// The account that claimed the workspace.
    pub fn owner_user(&self) -> &UserId {
        &self.owner_user
    }

    /// The accepted connections.
    pub fn connections(&self) -> impl Iterator<Item = &Attachment> {
        self.conns.values()
    }

    /// The number of accepted connections.
    pub fn len(&self) -> usize {
        self.conns.len()
    }

    /// True when no machine is connected.
    pub fn is_empty(&self) -> bool {
        self.conns.is_empty()
    }

    /// The connection of a machine.
    pub fn conn_of(&self, machine: &MachineId) -> Option<ConnId> {
        self.by_machine.get(machine).copied()
    }

    /// The attachment of a connection.
    pub fn attachment(&self, conn: ConnId) -> Option<&Attachment> {
        self.conns.get(&conn)
    }

    fn broadcast_except(&self, except: &[ConnId], msg: &RelayMsg, out: &mut Vec<Effect>) {
        for c in self.conns.keys() {
            if !except.contains(c) {
                out.push(text(*c, msg));
            }
        }
    }

    /// A new socket for `machine` under `user`. The shell calls this only after the socket proved
    /// the key behind `machine` ([`crate::admission::ProofOutcome::Proven`]).
    ///
    /// - The same machine id already connected (under any account): only the key holder can get here,
    ///   so the new connection replaces the old one. The old socket gets `bye 4001` and is closed; the
    ///   others see `peer.offline` then `peer.online` (so they reset their channel to it).
    /// - More than [`MAX_MACHINES_PER_ROOM`] (`4003`) or [`MAX_MACHINES_PER_ACCOUNT`] (`4004`): refused.
    /// - Accepted: the new socket gets `hello`, every other socket `peer.online`.
    ///
    /// What the caps still allow: an account holder who knows a workspace id can occupy up to
    /// [`MAX_MACHINES_PER_ACCOUNT`] slots with keys of their own (each proven, so they can never take a
    /// member's machine id). The daemons ignore machines that are not in their roster, and the room is
    /// not full until eight such accounts cooperate. Connection attempts and failed proofs are rate
    /// limited per account and workspace ([`crate::Relay::admit`]).
    pub fn connect(&mut self, conn: ConnId, user: UserId, machine: MachineId) -> Connected {
        let refused = |code, reason: &str| Connected {
            accepted: None,
            effects: bye(conn, code, reason).to_vec(),
        };
        if self.conns.contains_key(&conn) {
            // A shell bug (a reused handle); never let it overwrite another socket's entry.
            return refused(BYE_BAD_FRAME, "connection handle in use");
        }
        let replaced = self
            .by_machine
            .get(&machine)
            .and_then(|c| self.conns.get(c))
            .map(|old| old.conn);
        let others = self.conns.len() - usize::from(replaced.is_some());
        if others >= MAX_MACHINES_PER_ROOM {
            return refused(BYE_ROOM_FULL, "room is full");
        }
        let same_account = self
            .conns
            .values()
            .filter(|a| a.user == user && Some(a.conn) != replaced)
            .count();
        if same_account >= MAX_MACHINES_PER_ACCOUNT {
            return refused(BYE_ACCOUNT_FULL, "too many machines of this account");
        }

        let mut effects = Vec::new();
        if let Some(old) = replaced {
            effects.extend(bye(old, BYE_REPLACED, "replaced by a newer connection"));
            self.conns.remove(&old);
            self.by_machine.remove(&machine);
            self.broadcast_except(&[], &RelayMsg::PeerOffline { machine }, &mut effects);
        }
        let a = Attachment {
            conn,
            owner: user == self.owner_user,
            user,
            machine,
        };
        let hello = RelayMsg::Hello {
            you: machine,
            owner_user: self.owner_user.clone(),
            peers: self.conns.values().map(Attachment::presence).collect(),
        };
        effects.push(text(conn, &hello));
        let online = RelayMsg::PeerOnline {
            machine,
            user: a.user.clone(),
            owner: a.owner,
        };
        self.broadcast_except(&[], &online, &mut effects);
        self.conns.insert(conn, a.clone());
        self.by_machine.insert(machine, conn);
        Connected {
            accepted: Some(a),
            effects,
        }
    }

    /// A socket closed or failed. The others see `peer.offline` when it was the machine's current
    /// socket; a socket the room already dropped (replaced, refused, unknown) changes nothing.
    pub fn disconnect(&mut self, conn: ConnId) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(a) = self.conns.remove(&conn) {
            if self.by_machine.get(&a.machine) == Some(&conn) {
                self.by_machine.remove(&a.machine);
            }
            self.broadcast_except(&[], &RelayMsg::PeerOffline { machine: a.machine }, &mut effects);
        }
        effects
    }

    /// A binary frame from a socket: `<16 bytes destination><payload>`. Forwarded to the destination
    /// with the source's machine id in place of the destination's; when the destination is not
    /// connected the sender gets `unreachable`. A frame that is too short or larger than
    /// [`MAX_FRAME_BYTES`] closes the sender with `bye 4005`. Frames from unknown sockets are ignored.
    pub fn binary(&mut self, conn: ConnId, mut frame: Vec<u8>) -> Vec<Effect> {
        let Some(src) = self.conns.get(&conn).map(|a| a.machine) else {
            return Vec::new();
        };
        let dest = match decode_frame(&frame) {
            Ok((dest, _)) => dest,
            Err(_) => return self.drop_bad(conn, "malformed or oversized binary frame"),
        };
        let Some(to) = self.by_machine.get(&dest).copied() else {
            return vec![text(conn, &RelayMsg::Unreachable { machine: dest })];
        };
        if rewrite_frame(&mut frame, &src).is_err() {
            return self.drop_bad(conn, "malformed binary frame");
        }
        vec![Effect::Send {
            conn: to,
            frame: Frame::Binary(frame),
        }]
    }

    /// A text frame from a socket: a [`MachineMsg`]. `ping` gets `pong`, a repeated `prove` is ignored;
    /// anything else (or a frame
    /// larger than [`MAX_FRAME_BYTES`]) closes the sender with `bye 4005`.
    pub fn text(&mut self, conn: ConnId, frame: &str) -> Vec<Effect> {
        if !self.conns.contains_key(&conn) {
            return Vec::new();
        }
        if frame.len() > MAX_FRAME_BYTES {
            return self.drop_bad(conn, "oversized text frame");
        }
        match MachineMsg::from_json(frame) {
            Ok(MachineMsg::Ping) => vec![text(conn, &RelayMsg::Pong)],
            // A repeated proof after admission changes nothing.
            Ok(MachineMsg::Prove { .. }) => Vec::new(),
            Err(_) => self.drop_bad(conn, "unknown control message"),
        }
    }

    /// The shell saw a frame it could not even read (for example larger than its socket limit):
    /// closes the sender with `bye 4005`.
    pub fn bad_frame(&mut self, conn: ConnId) -> Vec<Effect> {
        if !self.conns.contains_key(&conn) {
            return Vec::new();
        }
        self.drop_bad(conn, "frame too large")
    }

    /// Closes every socket with `code` (for example [`smurg_proto::relay::BYE_GOING_AWAY`]) and empties
    /// the room.
    pub fn close_all(&mut self, code: u16, reason: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        for c in self.conns.keys() {
            effects.extend(bye(*c, code, reason));
        }
        self.conns.clear();
        self.by_machine.clear();
        effects
    }

    fn drop_bad(&mut self, conn: ConnId, reason: &str) -> Vec<Effect> {
        let mut effects = bye(conn, BYE_BAD_FRAME, reason).to_vec();
        effects.extend(self.disconnect(conn));
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smurg_proto::relay::encode_frame;

    fn u(s: &str) -> UserId {
        UserId::new(s).unwrap()
    }
    fn m(b: u8) -> MachineId {
        MachineId::from_bytes([b; 16])
    }
    fn msgs(effects: &[Effect], conn: ConnId) -> Vec<RelayMsg> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send {
                    conn: c,
                    frame: Frame::Text(t),
                } if *c == conn => Some(RelayMsg::from_json(t).unwrap()),
                _ => None,
            })
            .collect()
    }
    fn closes(effects: &[Effect]) -> Vec<(ConnId, u16)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Close { conn, code, .. } => Some((*conn, *code)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn hello_and_presence() {
        let mut r = Room::new(u("owner"));
        let c1 = r.connect(1, u("owner"), m(1));
        let a1 = c1.accepted.clone().unwrap();
        assert!(a1.owner);
        assert_eq!(
            msgs(&c1.effects, 1),
            vec![RelayMsg::Hello {
                you: m(1),
                owner_user: u("owner"),
                peers: vec![]
            }]
        );
        let c2 = r.connect(2, u("bob"), m(2));
        assert!(!c2.accepted.as_ref().unwrap().owner);
        assert_eq!(
            msgs(&c2.effects, 2),
            vec![RelayMsg::Hello {
                you: m(2),
                owner_user: u("owner"),
                peers: vec![PeerPresence {
                    machine: m(1),
                    user: u("owner"),
                    owner: true
                }]
            }]
        );
        assert_eq!(
            msgs(&c2.effects, 1),
            vec![RelayMsg::PeerOnline {
                machine: m(2),
                user: u("bob"),
                owner: false
            }]
        );
        let off = r.disconnect(2);
        assert_eq!(msgs(&off, 1), vec![RelayMsg::PeerOffline { machine: m(2) }]);
        assert!(r.disconnect(2).is_empty());
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn frames_are_rewritten_and_unreachable_reported() {
        let mut r = Room::new(u("owner"));
        r.connect(1, u("owner"), m(1));
        r.connect(2, u("bob"), m(2));
        let f = encode_frame(&m(2), b"hi").unwrap();
        let e = r.binary(1, f);
        assert_eq!(
            e,
            vec![Effect::Send {
                conn: 2,
                frame: Frame::Binary(encode_frame(&m(1), b"hi").unwrap())
            }]
        );
        let e = r.binary(1, encode_frame(&m(9), b"x").unwrap());
        assert_eq!(msgs(&e, 1), vec![RelayMsg::Unreachable { machine: m(9) }]);
        // too short: closed with 4005, others told
        let e = r.binary(2, vec![0; 3]);
        assert_eq!(closes(&e), vec![(2, BYE_BAD_FRAME)]);
        assert_eq!(msgs(&e, 1), vec![RelayMsg::PeerOffline { machine: m(2) }]);
        assert!(r.conn_of(&m(2)).is_none());
        // unknown socket: ignored
        assert!(r.binary(77, encode_frame(&m(1), b"x").unwrap()).is_empty());
    }

    #[test]
    fn oversized_frames_close() {
        let mut r = Room::new(u("owner"));
        r.connect(1, u("owner"), m(1));
        r.connect(2, u("owner"), m(2));
        let mut big = encode_frame(&m(2), &[]).unwrap();
        big.resize(MAX_FRAME_BYTES, 0);
        assert!(matches!(
            r.binary(1, big.clone())[0],
            Effect::Send { conn: 2, .. }
        ));
        big.push(0);
        assert_eq!(closes(&r.binary(1, big)), vec![(1, BYE_BAD_FRAME)]);
        assert_eq!(closes(&r.bad_frame(2)), vec![(2, BYE_BAD_FRAME)]);
        assert!(r.is_empty());
    }

    #[test]
    fn ping_pong_and_bad_text() {
        let mut r = Room::new(u("owner"));
        r.connect(1, u("owner"), m(1));
        assert_eq!(msgs(&r.text(1, r#"{"t":"ping"}"#), 1), vec![RelayMsg::Pong]);
        let e = r.text(1, r#"{"t":"nope"}"#);
        assert_eq!(closes(&e), vec![(1, BYE_BAD_FRAME)]);
        assert!(r.text(1, r#"{"t":"ping"}"#).is_empty());
    }

    #[test]
    fn a_proven_connection_replaces_whatever_holds_the_id() {
        let mut r = Room::new(u("owner"));
        r.connect(1, u("bob"), m(1));
        r.connect(2, u("owner"), m(2));
        // another account that proved the key of m(1): replaces it
        let c = r.connect(3, u("eve"), m(1));
        assert!(c.accepted.is_some());
        assert_eq!(closes(&c.effects), vec![(1, BYE_REPLACED)]);
        assert!(matches!(
            msgs(&c.effects, 1)[0],
            RelayMsg::Bye {
                code: BYE_REPLACED,
                ..
            }
        ));
        assert_eq!(
            msgs(&c.effects, 2),
            vec![
                RelayMsg::PeerOffline { machine: m(1) },
                RelayMsg::PeerOnline {
                    machine: m(1),
                    user: u("eve"),
                    owner: false
                }
            ]
        );
        // the same account again: replaces too
        let c = r.connect(4, u("bob"), m(1));
        assert!(c.accepted.is_some());
        assert_eq!(closes(&c.effects), vec![(3, BYE_REPLACED)]);
        assert_eq!(r.conn_of(&m(1)), Some(4));
        // the old sockets' close events later change nothing
        assert!(r.disconnect(1).is_empty());
        assert!(r.disconnect(3).is_empty());
        assert_eq!(r.len(), 2);
        // reused handle refused
        assert!(r.connect(4, u("bob"), m(7)).accepted.is_none());
    }

    #[test]
    fn caps() {
        let mut r = Room::new(u("owner"));
        for i in 0..MAX_MACHINES_PER_ACCOUNT as u8 {
            assert!(r.connect(u64::from(i), u("bob"), m(i)).accepted.is_some());
        }
        let c = r.connect(100, u("bob"), m(100));
        assert_eq!(closes(&c.effects), vec![(100, BYE_ACCOUNT_FULL)]);
        // replacing one of bob's machines still works at the account cap
        assert!(r.connect(101, u("bob"), m(0)).accepted.is_some());
        let mut n = 200u64;
        let mut i = 0u8;
        while r.len() < MAX_MACHINES_PER_ROOM {
            let user = u(&format!("user{}", i / 8));
            assert!(r.connect(n, user, m(120 + i)).accepted.is_some());
            n += 1;
            i += 1;
        }
        let c = r.connect(999, u("late"), m(250));
        assert_eq!(closes(&c.effects), vec![(999, BYE_ROOM_FULL)]);
        // a replacement in a full room is allowed
        assert!(r.connect(1000, u("bob"), m(1)).accepted.is_some());
        assert_eq!(r.len(), MAX_MACHINES_PER_ROOM);
    }

    #[test]
    fn rebuild_from_attachments() {
        let mut r = Room::new(u("owner"));
        r.connect(5, u("owner"), m(1));
        r.connect(9, u("bob"), m(2));
        let saved: Vec<Attachment> = r
            .connections()
            .map(|a| serde_json::from_str(&serde_json::to_string(a).unwrap()).unwrap())
            .collect();
        let (mut r2, stale) = Room::from_connections(u("owner"), saved);
        assert!(stale.is_empty());
        assert_eq!(r2.len(), 2);
        assert!(r2.attachment(5).unwrap().owner);
        let e = r2.binary(9, encode_frame(&m(1), b"x").unwrap());
        assert!(matches!(e[0], Effect::Send { conn: 5, .. }));
        // a forged owner flag is recomputed; duplicate machine ids keep the newest socket
        let (r3, stale) = Room::from_connections(
            u("owner"),
            vec![
                Attachment {
                    conn: 1,
                    user: u("bob"),
                    machine: m(3),
                    owner: true,
                },
                Attachment {
                    conn: 2,
                    user: u("bob"),
                    machine: m(3),
                    owner: true,
                },
            ],
        );
        assert_eq!(stale, vec![1]);
        assert_eq!(r3.conn_of(&m(3)), Some(2));
        assert!(!r3.attachment(2).unwrap().owner);
    }

    #[test]
    fn rebuild_skips_pending_sockets() {
        use crate::admission::{PendingProof, SocketState};
        let mut r = Room::new(u("owner"));
        r.connect(5, u("owner"), m(1));
        let member = r.attachment(5).unwrap().clone();
        let pending: PendingProof = serde_json::from_value(serde_json::json!({
            "conn": 6,
            "workspace": smurg_proto::ids::WorkspaceId::from_random_bytes([1; 16]),
            "user": "bob",
            "machine_key": "A".repeat(43),
            "relay_key": "A".repeat(43),
            "relay_secret": "A".repeat(43),
            "nonce": "A".repeat(43),
            "deadline_ms": 10,
        }))
        .unwrap();
        // the stored form survives a round trip (the Durable Object attachment)
        let states = vec![
            SocketState::Member(member),
            SocketState::Pending(pending),
            SocketState::Gone,
        ];
        let states: Vec<SocketState> =
            serde_json::from_str(&serde_json::to_string(&states).unwrap()).unwrap();
        let (mut r2, stale) = Room::from_sockets(u("owner"), states);
        assert!(stale.is_empty());
        assert_eq!(r2.len(), 1);
        assert!(r2.attachment(6).is_none());
        // the pending socket gets no presence and cannot send frames
        let c = r2.connect(7, u("carol"), m(3));
        assert!(msgs(&c.effects, 6).is_empty());
        assert!(r2.binary(6, encode_frame(&m(1), b"x").unwrap()).is_empty());
        assert!(r2.text(6, r#"{"t":"ping"}"#).is_empty());
    }

    #[test]
    fn close_all_says_bye() {
        let mut r = Room::new(u("owner"));
        r.connect(1, u("owner"), m(1));
        r.connect(2, u("bob"), m(2));
        let e = r.close_all(smurg_proto::relay::BYE_GOING_AWAY, "shutdown");
        assert_eq!(closes(&e).len(), 2);
        assert!(r.is_empty());
    }
}
