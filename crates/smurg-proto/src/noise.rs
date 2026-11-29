//! The Noise channel between two machines (section 6), sans-I/O.
//!
//! - Patterns: [`PATTERN_XX`] for member machines, [`PATTERN_XXPSK3`] for a join (the psk comes from the
//!   invite, [`crate::invite::Invite::psk`]).
//! - Prologue: `"smurg/8" ‖ workspaceId` ([`crate::peer::prologue`]).
//! - [`Handshake`]: feed it the peer's handshake messages with [`Handshake::read_message`] and send what
//!   [`Handshake::write_message`] returns, while [`Handshake::is_my_turn`]. `XX` takes three messages:
//!   initiator → responder → initiator. Then check [`Handshake::remote_static`] against the roster and
//!   call [`Handshake::into_channel`]. The lower machine id is the initiator
//!   ([`crate::ids::MachineId::initiates_with`]).
//! - [`Channel`]: a message is `u32be length ‖ bytes` split over transport records of at most
//!   [`MAX_RECORD_PLAINTEXT`] plaintext bytes; [`Channel::seal`] returns the records of one message and
//!   [`Channel::open`] takes records one by one and returns a message when it is complete. Every message
//!   starts in a new record; a record that holds bytes past the end of its message is a framing error.
//!
//! The handshake payloads are empty; the first transport message is the [`crate::peer::Hello`].

use crate::error::{Error, Result};
use crate::ids::{MachineId, WorkspaceId};
use crate::peer::{PeerMsg, prologue};
use snow::params::NoiseParams;
use snow::resolvers::{CryptoResolver, DefaultResolver};
use std::fmt;

/// The pattern between member machines.
pub const PATTERN_XX: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// The pattern of a join.
pub const PATTERN_XXPSK3: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";
/// The largest Noise message.
pub const MAX_NOISE_MESSAGE: usize = 65535;
/// The AEAD tag length.
pub const TAG_LEN: usize = 16;
/// The most plaintext bytes in one transport record (65535 − 16).
pub const MAX_RECORD_PLAINTEXT: usize = MAX_NOISE_MESSAGE - TAG_LEN;
/// The largest message a channel accepts (the length prefix excluded): 16 MiB.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

fn noise_err(e: snow::Error) -> Error {
    Error::Noise(e.to_string())
}

fn params(pattern: &str) -> Result<NoiseParams> {
    pattern.parse().map_err(noise_err)
}

/// A machine's X25519 static key pair (`node.key`).
#[derive(Clone, PartialEq, Eq)]
pub struct StaticKeypair {
    /// The private key.
    pub private: [u8; 32],
    /// The public key.
    pub public: [u8; 32],
}

impl fmt::Debug for StaticKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticKeypair")
            .field("public", &hex::encode(self.public))
            .field("private", &"<redacted>")
            .finish()
    }
}

impl StaticKeypair {
    /// A new random key pair.
    pub fn generate() -> Result<Self> {
        let mut private = [0u8; 32];
        getrandom::fill(&mut private).map_err(|e| Error::Random(e.to_string()))?;
        StaticKeypair::from_private(private)
    }

    /// The key pair of a stored private key.
    pub fn from_private(private: [u8; 32]) -> Result<Self> {
        let p = params(PATTERN_XX)?;
        let mut dh = DefaultResolver
            .resolve_dh(&p.dh)
            .ok_or_else(|| Error::Noise("no X25519 implementation".into()))?;
        dh.set(&private);
        let public: [u8; 32] = dh
            .pubkey()
            .try_into()
            .map_err(|_| Error::Noise("X25519 public key is not 32 bytes".into()))?;
        Ok(StaticKeypair { private, public })
    }

    /// This machine's id.
    pub fn machine_id(&self) -> MachineId {
        MachineId::from_noise_key(&self.public)
    }
}

/// Which side of the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Sends the first message (the lower machine id; the joiner on a join).
    Initiator,
    /// Receives the first message.
    Responder,
}

impl Side {
    /// The side of `local` towards `remote` by the machine id rule.
    pub fn between(local: &MachineId, remote: &MachineId) -> Side {
        if local.initiates_with(remote) {
            Side::Initiator
        } else {
            Side::Responder
        }
    }
}

/// A Noise handshake in progress.
pub struct Handshake {
    state: snow::HandshakeState,
}

impl fmt::Debug for Handshake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handshake")
            .field("initiator", &self.state.is_initiator())
            .field("finished", &self.state.is_handshake_finished())
            .finish()
    }
}

impl Handshake {
    /// An `XX` handshake (psk `None`) or an `XXpsk3` join handshake (psk `Some`) for `workspace`.
    pub fn new(
        side: Side,
        local: &StaticKeypair,
        workspace: &WorkspaceId,
        psk: Option<&[u8; 32]>,
    ) -> Result<Self> {
        let p = params(if psk.is_some() { PATTERN_XXPSK3 } else { PATTERN_XX })?;
        let prologue = prologue(workspace);
        let mut b = snow::Builder::new(p)
            .local_private_key(&local.private)
            .map_err(noise_err)?;
        b = b.prologue(&prologue).map_err(noise_err)?;
        if let Some(psk) = psk {
            b = b.psk(3, psk).map_err(noise_err)?;
        }
        let state = match side {
            Side::Initiator => b.build_initiator(),
            Side::Responder => b.build_responder(),
        }
        .map_err(noise_err)?;
        Ok(Handshake { state })
    }

    /// An `XX` initiator.
    pub fn initiator(local: &StaticKeypair, workspace: &WorkspaceId) -> Result<Self> {
        Handshake::new(Side::Initiator, local, workspace, None)
    }

    /// An `XX` responder.
    pub fn responder(local: &StaticKeypair, workspace: &WorkspaceId) -> Result<Self> {
        Handshake::new(Side::Responder, local, workspace, None)
    }

    /// True when the next step is [`Handshake::write_message`].
    pub fn is_my_turn(&self) -> bool {
        !self.state.is_handshake_finished() && self.state.is_my_turn()
    }

    /// True when the handshake is complete.
    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// True for the initiator.
    pub fn is_initiator(&self) -> bool {
        self.state.is_initiator()
    }

    /// Writes the next handshake message (empty payload).
    pub fn write_message(&mut self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; MAX_NOISE_MESSAGE];
        let n = self.state.write_message(&[], &mut buf).map_err(noise_err)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Reads the peer's handshake message. A wrong psk or prologue fails here.
    pub fn read_message(&mut self, message: &[u8]) -> Result<()> {
        if message.len() > MAX_NOISE_MESSAGE {
            return Err(Error::Noise("handshake message too long".into()));
        }
        let mut buf = vec![0u8; MAX_NOISE_MESSAGE];
        self.state.read_message(message, &mut buf).map_err(noise_err)?;
        Ok(())
    }

    /// The peer's static public key, once received.
    pub fn remote_static(&self) -> Option<[u8; 32]> {
        self.state.get_remote_static().and_then(|k| k.try_into().ok())
    }

    /// The peer's machine id, once its static key is received.
    pub fn remote_machine_id(&self) -> Option<MachineId> {
        self.remote_static().map(|k| MachineId::from_noise_key(&k))
    }

    /// The channel, once the handshake is finished.
    pub fn into_channel(self) -> Result<Channel> {
        let remote = self
            .remote_static()
            .ok_or_else(|| Error::Noise("no remote static key".into()))?;
        let transport = self.state.into_transport_mode().map_err(noise_err)?;
        Ok(Channel {
            transport,
            remote,
            pending: Vec::new(),
            expected: None,
            max_message: MAX_MESSAGE,
        })
    }
}

/// An established channel: seals and opens messages.
pub struct Channel {
    transport: snow::TransportState,
    remote: [u8; 32],
    pending: Vec<u8>,
    expected: Option<usize>,
    max_message: usize,
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel")
            .field("remote", &MachineId::from_noise_key(&self.remote))
            .field("buffered", &self.pending.len())
            .finish()
    }
}

impl Channel {
    /// The peer's static public key.
    pub fn remote_static(&self) -> [u8; 32] {
        self.remote
    }

    /// The peer's machine id.
    pub fn remote_machine_id(&self) -> MachineId {
        MachineId::from_noise_key(&self.remote)
    }

    /// Lowers the largest accepted message (default [`MAX_MESSAGE`]).
    pub fn set_max_message(&mut self, max: usize) {
        self.max_message = max.min(MAX_MESSAGE);
    }

    /// Encrypts one message into records (each at most [`MAX_NOISE_MESSAGE`] bytes, each one relay
    /// frame payload).
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<Vec<u8>>> {
        if message.len() > self.max_message {
            return Err(Error::TooLarge(format!("message of {} bytes", message.len())));
        }
        let len = u32::try_from(message.len()).map_err(|_| Error::TooLarge("message".into()))?;
        let mut plain = Vec::with_capacity(4 + message.len());
        plain.extend_from_slice(&len.to_be_bytes());
        plain.extend_from_slice(message);
        let mut records = Vec::with_capacity(plain.len() / MAX_RECORD_PLAINTEXT + 1);
        for chunk in plain.chunks(MAX_RECORD_PLAINTEXT) {
            let mut out = vec![0u8; chunk.len() + TAG_LEN];
            let n = self.transport.write_message(chunk, &mut out).map_err(noise_err)?;
            out.truncate(n);
            records.push(out);
        }
        Ok(records)
    }

    /// Decrypts one record. Returns the message when this record completes it. Any error (a record that
    /// does not decrypt, a length over the limit, bytes past the end of a message) is final: drop the
    /// channel.
    pub fn open(&mut self, record: &[u8]) -> Result<Option<Vec<u8>>> {
        if record.len() > MAX_NOISE_MESSAGE || record.len() < TAG_LEN {
            return Err(Error::Framing(format!("record of {} bytes", record.len())));
        }
        let mut plain = vec![0u8; record.len()];
        let n = self
            .transport
            .read_message(record, &mut plain)
            .map_err(noise_err)?;
        plain.truncate(n);
        self.pending.extend_from_slice(&plain);
        if self.expected.is_none() {
            if self.pending.len() < 4 {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                return Err(Error::Framing(
                    "a message must start with its 4-byte length".into(),
                ));
            }
            let len =
                u32::from_be_bytes([self.pending[0], self.pending[1], self.pending[2], self.pending[3]]);
            let len = usize::try_from(len).map_err(|_| Error::TooLarge("message".into()))?;
            if len > self.max_message {
                return Err(Error::TooLarge(format!("message of {len} bytes")));
            }
            self.pending.drain(..4);
            self.expected = Some(len);
        }
        let want = self.expected.unwrap_or(0);
        match self.pending.len().cmp(&want) {
            std::cmp::Ordering::Less => Ok(None),
            std::cmp::Ordering::Equal => {
                self.expected = None;
                Ok(Some(std::mem::take(&mut self.pending)))
            }
            std::cmp::Ordering::Greater => Err(Error::Framing("bytes past the end of a message".into())),
        }
    }

    /// Encodes and seals a [`PeerMsg`].
    pub fn seal_msg(&mut self, msg: &PeerMsg) -> Result<Vec<Vec<u8>>> {
        self.seal(&msg.encode()?)
    }

    /// Opens a record and decodes the [`PeerMsg`] it completes.
    pub fn open_msg(&mut self, record: &[u8]) -> Result<Option<PeerMsg>> {
        self.open(record)?.map(|m| PeerMsg::decode(&m)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::{PeerEvent, PeerReq};

    fn ws() -> WorkspaceId {
        WorkspaceId::from_random_bytes([4; 16])
    }

    /// Runs a handshake to completion; returns (initiator, responder) channels.
    fn run(mut i: Handshake, mut r: Handshake) -> Result<(Channel, Channel)> {
        let mut turn = 0;
        while !(i.is_finished() && r.is_finished()) {
            let (a, b) = if turn % 2 == 0 {
                (&mut i, &mut r)
            } else {
                (&mut r, &mut i)
            };
            assert!(a.is_my_turn());
            let m = a.write_message()?;
            b.read_message(&m)?;
            turn += 1;
            assert!(turn <= 3);
        }
        assert_eq!(turn, 3);
        Ok((i.into_channel()?, r.into_channel()?))
    }

    #[test]
    fn keypair_from_private_matches() {
        let k = StaticKeypair::generate().unwrap();
        assert_eq!(StaticKeypair::from_private(k.private).unwrap(), k);
        assert!(!format!("{k:?}").contains(&hex::encode(k.private)));
    }

    #[test]
    fn xx_handshake_and_transport() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let i = Handshake::initiator(&a, &ws()).unwrap();
        let r = Handshake::responder(&b, &ws()).unwrap();
        let (mut ci, mut cr) = run(i, r).unwrap();
        assert_eq!(ci.remote_static(), b.public);
        assert_eq!(cr.remote_static(), a.public);
        assert_eq!(cr.remote_machine_id(), a.machine_id());
        for msg in [&b"hello"[..], b"", b"x"] {
            let recs = ci.seal(msg).unwrap();
            assert_eq!(recs.len(), 1);
            assert_eq!(cr.open(&recs[0]).unwrap().as_deref(), Some(msg));
        }
        let m = PeerMsg::Req {
            id: 1,
            body: PeerReq::ListSessions,
        };
        let recs = cr.seal_msg(&m).unwrap();
        assert_eq!(ci.open_msg(&recs[0]).unwrap(), Some(m));
    }

    #[test]
    fn psk_handshake() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let psk = [7u8; 32];
        let i = Handshake::new(Side::Initiator, &a, &ws(), Some(&psk)).unwrap();
        let r = Handshake::new(Side::Responder, &b, &ws(), Some(&psk)).unwrap();
        let (mut ci, mut cr) = run(i, r).unwrap();
        let recs = ci.seal(b"join").unwrap();
        assert_eq!(cr.open(&recs[0]).unwrap().as_deref(), Some(&b"join"[..]));
    }

    #[test]
    fn wrong_psk_fails() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let i = Handshake::new(Side::Initiator, &a, &ws(), Some(&[7; 32])).unwrap();
        let r = Handshake::new(Side::Responder, &b, &ws(), Some(&[8; 32])).unwrap();
        assert!(matches!(run(i, r), Err(Error::Noise(_))));
    }

    #[test]
    fn wrong_prologue_or_pattern_fails() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let i = Handshake::initiator(&a, &ws()).unwrap();
        let r = Handshake::responder(&b, &WorkspaceId::from_random_bytes([5; 16])).unwrap();
        assert!(run(i, r).is_err());
        let i = Handshake::initiator(&a, &ws()).unwrap();
        let r = Handshake::new(Side::Responder, &b, &ws(), Some(&[1; 32])).unwrap();
        assert!(run(i, r).is_err());
    }

    #[test]
    fn large_message_spans_records() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let (mut ci, mut cr) = run(
            Handshake::initiator(&a, &ws()).unwrap(),
            Handshake::responder(&b, &ws()).unwrap(),
        )
        .unwrap();
        let msg: Vec<u8> = (0..200 * 1024).map(|i| (i % 251) as u8).collect();
        let recs = ci.seal(&msg).unwrap();
        assert_eq!(recs.len(), (msg.len() + 4).div_ceil(MAX_RECORD_PLAINTEXT));
        assert!(recs.iter().all(|r| r.len() <= MAX_NOISE_MESSAGE));
        assert!(
            recs[..recs.len() - 1]
                .iter()
                .all(|r| r.len() == MAX_NOISE_MESSAGE)
        );
        let mut got = None;
        for (n, r) in recs.iter().enumerate() {
            let out = cr.open(r).unwrap();
            if n + 1 < recs.len() {
                assert!(out.is_none());
            } else {
                got = out;
            }
        }
        assert_eq!(got.unwrap(), msg);
        // the next message starts cleanly
        let recs = ci.seal_msg(&PeerMsg::Ev(PeerEvent::Sessions(vec![]))).unwrap();
        assert_eq!(
            cr.open_msg(&recs[0]).unwrap(),
            Some(PeerMsg::Ev(PeerEvent::Sessions(vec![])))
        );
    }

    #[test]
    fn tampered_or_reordered_records_fail() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let (mut ci, mut cr) = run(
            Handshake::initiator(&a, &ws()).unwrap(),
            Handshake::responder(&b, &ws()).unwrap(),
        )
        .unwrap();
        let mut r1 = ci.seal(b"one").unwrap().remove(0);
        r1[0] ^= 1;
        assert!(cr.open(&r1).is_err());

        let (mut ci, mut cr) = run(
            Handshake::initiator(&a, &ws()).unwrap(),
            Handshake::responder(&b, &ws()).unwrap(),
        )
        .unwrap();
        let r1 = ci.seal(b"one").unwrap().remove(0);
        let r2 = ci.seal(b"two").unwrap().remove(0);
        assert!(cr.open(&r2).is_err());
        let _ = r1;
    }

    #[test]
    fn oversized_length_is_refused() {
        let a = StaticKeypair::generate().unwrap();
        let b = StaticKeypair::generate().unwrap();
        let (mut ci, mut cr) = run(
            Handshake::initiator(&a, &ws()).unwrap(),
            Handshake::responder(&b, &ws()).unwrap(),
        )
        .unwrap();
        cr.set_max_message(10);
        let recs = ci.seal(&[0u8; 11]).unwrap();
        assert!(matches!(cr.open(&recs[0]), Err(Error::TooLarge(_))));
    }

    #[test]
    fn side_rule() {
        let lo = MachineId::from_bytes([0; 16]);
        let hi = MachineId::from_bytes([1; 16]);
        assert_eq!(Side::between(&lo, &hi), Side::Initiator);
        assert_eq!(Side::between(&hi, &lo), Side::Responder);
    }
}
