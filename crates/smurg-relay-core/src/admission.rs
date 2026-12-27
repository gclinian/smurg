//! The admission proof of a room socket (DESIGN.md section 5).
//!
//! A machine connects with its X25519 public key (`?key=`); [`crate::Relay::admit`] derives the
//! machine id from it. Before the socket is in the room the relay sends
//! `{t:"challenge", relay_key, nonce}` (an ephemeral X25519 key and 32 random bytes made for this
//! socket); the machine answers `{t:"prove", mac}` with [`smurg_proto::relay::admission_mac`] keyed by
//! the X25519 result of its static private key and `relay_key`. Only the holder of the private key
//! behind the machine id can answer, so only it reaches [`crate::Room::connect`].
//!
//! Until then the socket receives nothing but the challenge, and everything it sends except a
//! `prove` is dropped. A wrong `prove`, or none within [`PROOF_TIMEOUT_MS`], closes the socket with
//! `bye 4006` ([`BYE_UNAUTHORIZED`]); the shell counts that as a failed proof
//! ([`crate::Relay::note_failed_proof`]).
//!
//! The waiting state is one serializable [`PendingProof`]: a Cloudflare Durable Object keeps it in the
//! socket's attachment ([`SocketState::Pending`]) so that it survives hibernation. It holds the
//! ephemeral private key: shells store it only there and never log it (its `Debug` is redacted).

use crate::platform::Random;
use crate::room::{Access, Attachment, ConnId, Effect, Frame};
use crate::router::Admission;
use serde::{Deserialize, Serialize};
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::relay::{
    ADMISSION_TIMEOUT_SECS, BYE_UNAUTHORIZED, Bytes32, MAX_FRAME_BYTES, MachineMsg, RelayMsg,
    admission_verify, x25519_public_key,
};
use std::fmt;

/// How long a socket may take to prove its key, in milliseconds.
pub const PROOF_TIMEOUT_MS: u64 = ADMISSION_TIMEOUT_SECS * 1000;

/// A socket that was sent a challenge and has not answered yet.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingProof {
    /// The shell's handle of the socket.
    pub conn: ConnId,
    /// The room.
    pub workspace: WorkspaceId,
    /// The account of the bearer.
    pub user: UserId,
    /// The machine's X25519 public key from `?key=`.
    pub machine_key: Bytes32,
    /// The relay's ephemeral public key sent in the challenge.
    pub relay_key: Bytes32,
    /// The relay's ephemeral private key. Secret: never logged, only stored with the socket.
    relay_secret: Bytes32,
    /// The challenge nonce.
    nonce: Bytes32,
    /// When the proof must have arrived, milliseconds since the epoch.
    pub deadline_ms: u64,
    /// What the account may do in the room, for [`crate::Room::connect_as`].
    #[serde(default)]
    pub access: Access,
}

impl fmt::Debug for PendingProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingProof")
            .field("conn", &self.conn)
            .field("workspace", &self.workspace)
            .field("user", &self.user)
            .field("machine", &self.machine())
            .field("deadline_ms", &self.deadline_ms)
            .finish_non_exhaustive()
    }
}

/// What a frame did to a [`PendingProof`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofOutcome {
    /// The key is proven: the shell now calls [`crate::Room::connect_as`] with `user`, `machine` and
    /// [`PendingProof::access`].
    Proven {
        /// The account of the bearer.
        user: UserId,
        /// The machine id of the proven key.
        machine: MachineId,
    },
    /// The proof is wrong or late: execute the effects (`bye 4006`, close), forget the socket and count
    /// a failed proof.
    Refused(Vec<Effect>),
    /// Not a proof (a binary frame, a `ping`, anything else): dropped, the socket keeps waiting.
    Ignored,
}

/// What a shell stores with each room socket (a Durable Object: as its attachment). Only
/// [`SocketState::Member`] sockets are in the room ([`crate::Room::from_sockets`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "s", rename_all = "snake_case")]
pub enum SocketState {
    /// Waiting for the admission proof.
    Pending(PendingProof),
    /// In the room.
    Member(Attachment),
    /// Refused, replaced or closed: the room does not count it.
    Gone,
}

fn refuse(conn: ConnId, reason: &str) -> Vec<Effect> {
    let bye = RelayMsg::Bye {
        code: BYE_UNAUTHORIZED,
        reason: reason.to_string(),
    };
    vec![
        Effect::Send {
            conn,
            frame: Frame::Text(bye.to_json().unwrap_or_default()),
        },
        Effect::Close {
            conn,
            code: BYE_UNAUTHORIZED,
            reason: reason.to_string(),
        },
    ]
}

impl PendingProof {
    /// A new challenge for an admitted socket: draws the ephemeral key and the nonce. Returns the
    /// pending state (the shell stores it with the socket) and the challenge frame to send.
    pub fn new(
        conn: ConnId,
        admission: &Admission,
        random: &dyn Random,
        now_ms: u64,
    ) -> Result<(PendingProof, Effect), String> {
        PendingProof::start(
            conn,
            admission.workspace,
            admission.account.user.clone(),
            admission.machine_key,
            admission.access.clone(),
            random,
            now_ms,
        )
    }

    /// [`PendingProof::new`] from the admitted values one by one (a Durable Object gets them in
    /// internal headers).
    pub fn start(
        conn: ConnId,
        workspace: WorkspaceId,
        user: UserId,
        machine_key: [u8; 32],
        access: Access,
        random: &dyn Random,
        now_ms: u64,
    ) -> Result<(PendingProof, Effect), String> {
        let mut secret = [0u8; 32];
        let mut nonce = [0u8; 32];
        random.fill(&mut secret)?;
        random.fill(&mut nonce)?;
        let relay_key = x25519_public_key(&secret);
        let p = PendingProof {
            conn,
            workspace,
            user,
            machine_key: Bytes32(machine_key),
            relay_key: Bytes32(relay_key),
            relay_secret: Bytes32(secret),
            nonce: Bytes32(nonce),
            deadline_ms: now_ms.saturating_add(PROOF_TIMEOUT_MS),
            access,
        };
        let challenge = p.challenge();
        Ok((p, challenge))
    }

    /// The challenge frame (the same every time it is asked for).
    pub fn challenge(&self) -> Effect {
        let msg = RelayMsg::Challenge {
            relay_key: self.relay_key,
            nonce: self.nonce,
        };
        Effect::Send {
            conn: self.conn,
            frame: Frame::Text(msg.to_json().unwrap_or_default()),
        }
    }

    /// The machine id of the key the socket claims.
    pub fn machine(&self) -> MachineId {
        MachineId::from_noise_key(&self.machine_key.0)
    }

    /// True once the deadline passed.
    pub fn expired(&self, now_ms: u64) -> bool {
        now_ms >= self.deadline_ms
    }

    /// The effects that close a socket that did not answer in time.
    pub fn timed_out(&self) -> Vec<Effect> {
        refuse(self.conn, "no admission proof in time")
    }

    /// A text frame from the waiting socket.
    pub fn on_text(&self, frame: &str, now_ms: u64) -> ProofOutcome {
        if self.expired(now_ms) {
            return ProofOutcome::Refused(self.timed_out());
        }
        if frame.len() > MAX_FRAME_BYTES {
            return ProofOutcome::Ignored;
        }
        match MachineMsg::from_json(frame) {
            Ok(MachineMsg::Prove { mac }) => {
                if admission_verify(
                    &self.relay_secret.0,
                    &self.machine_key.0,
                    &self.workspace,
                    &self.nonce.0,
                    &mac.0,
                ) {
                    ProofOutcome::Proven {
                        user: self.user.clone(),
                        machine: self.machine(),
                    }
                } else {
                    ProofOutcome::Refused(refuse(self.conn, "the admission proof is wrong"))
                }
            }
            Ok(MachineMsg::Ping) | Err(_) => ProofOutcome::Ignored,
        }
    }
}
