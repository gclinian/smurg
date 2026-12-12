//! Identifiers. Every id serializes as its canonical string (in JSON and in MessagePack), parses
//! strictly, and has a `from_random_bytes` constructor; `generate()` (feature `rand`) draws the bytes from
//! the operating system's RNG.
//!
//! | Type | Form | Source |
//! |---|---|---|
//! | [`WorkspaceId`] | `ws_` + 22 base64url characters (16 bytes) | random, claimed at the relay |
//! | [`MachineId`] | 32 lowercase hex characters (16 bytes) | first 16 bytes of BLAKE2s-256(Noise static public key) |
//! | [`UserId`] | opaque, 1 to 128 printable ASCII characters | the relay account |
//! | [`SessionId`] | `s_` + 16 hex | random |
//! | [`MailId`] | `m_` + 16 hex | derived from the sender's request id ([`MailId::derive`]) |
//! | [`TaskId`] | `t_` + 16 hex | derived from the sender's request id ([`TaskId::derive`]) |
//! | [`InboxItemId`] | `i_` + 16 hex | random |
//! | [`InviteId`] | 32 hex (16 bytes) | BLAKE2s("smurg-invite-id" ‖ secret)[..16] |

use crate::b64;
use crate::error::{Error, Result};
use crate::hash::blake2s;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

macro_rules! string_serde {
    ($t:ty) => {
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($t), self)
            }
        }
    };
}

/// A workspace id: `ws_` followed by 22 base64url characters (16 bytes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub struct WorkspaceId([u8; 16]);

impl WorkspaceId {
    /// The prefix of every workspace id.
    pub const PREFIX: &'static str = "ws_";

    /// Makes an id from 16 random bytes the caller drew.
    pub fn from_random_bytes(bytes: [u8; 16]) -> Self {
        WorkspaceId(bytes)
    }

    /// Makes a new random id.
    #[cfg(feature = "rand")]
    pub fn generate() -> Result<Self> {
        Ok(WorkspaceId(crate::hash::random()?))
    }

    /// The 16 bytes behind the id.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// The id of the room of one account's own computers (section 6a): the first 16 bytes of
    /// BLAKE2s-256 of `"smurg-own-room/1"` and the account's user id. It names no workspace: the relay
    /// keeps these rooms apart from the workspaces' rooms, and the id only stands for the room in the
    /// admission proof and in the Noise prologue of the channels between those computers.
    pub fn own_room(user: &UserId) -> Self {
        let h = blake2s(&[b"smurg-own-room/1", user.as_str().as_bytes()]);
        let mut a = [0u8; 16];
        a.copy_from_slice(&h[..16]);
        WorkspaceId(a)
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", Self::PREFIX, b64::url_encode(&self.0))
    }
}

impl FromStr for WorkspaceId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let bad = || Error::invalid_id("workspace", s);
        let rest = s.strip_prefix(Self::PREFIX).ok_or_else(bad)?;
        if rest.len() != 22 {
            return Err(bad());
        }
        let bytes = b64::url_decode(rest).map_err(|_| bad())?;
        let arr: [u8; 16] = bytes.try_into().map_err(|_| bad())?;
        Ok(WorkspaceId(arr))
    }
}
string_serde!(WorkspaceId);

/// A machine id: the first 16 bytes of BLAKE2s-256 of the machine's Noise static public key, written as
/// 32 lowercase hex characters. Ordering is bytewise; the lower id is the Noise initiator (section 6).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub struct MachineId([u8; 16]);

impl MachineId {
    /// The length in bytes (also the length of the id prefix of a relay binary frame).
    pub const LEN: usize = 16;

    /// Derives the id from a Noise static public key (X25519, 32 bytes).
    pub fn from_noise_key(public_key: &[u8; 32]) -> Self {
        let h = blake2s(&[public_key]);
        let mut a = [0u8; 16];
        a.copy_from_slice(&h[..16]);
        MachineId(a)
    }

    /// Wraps 16 raw bytes (for example the prefix of a relay frame).
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        MachineId(bytes)
    }

    /// The 16 bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// True when this machine is the Noise initiator towards `other` (the lower id initiates).
    pub fn initiates_with(&self, other: &MachineId) -> bool {
        self < other
    }
}

impl fmt::Display for MachineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl FromStr for MachineId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let bad = || Error::invalid_id("machine", s);
        if s.len() != 32
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad());
        }
        let mut a = [0u8; 16];
        hex::decode_to_slice(s, &mut a).map_err(|_| bad())?;
        Ok(MachineId(a))
    }
}
string_serde!(MachineId);

/// A relay account id (`sub` of the relay's tokens). Opaque: 1 to 128 printable ASCII characters
/// without spaces.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub struct UserId(String);

impl UserId {
    /// Validates and wraps an account id.
    pub fn new(s: impl Into<String>) -> Result<Self> {
        let s = s.into();
        if s.is_empty() || s.len() > 128 || !s.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::invalid_id("user", &s));
        }
        Ok(UserId(s))
    }

    /// The id text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for UserId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        UserId::new(s)
    }
}
string_serde!(UserId);

macro_rules! hex_id {
    ($(#[$doc:meta])* $name:ident, $prefix:literal, $kind:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
        pub struct $name([u8; 8]);

        impl $name {
            /// The prefix of this id kind.
            pub const PREFIX: &'static str = $prefix;

            /// Makes an id from 8 random bytes the caller drew.
            pub fn from_random_bytes(bytes: [u8; 8]) -> Self {
                $name(bytes)
            }

            /// Makes a new random id.
            #[cfg(feature = "rand")]
            pub fn generate() -> Result<Self> {
                Ok($name(crate::hash::random()?))
            }

            /// The 8 bytes behind the id.
            pub fn as_bytes(&self) -> &[u8; 8] {
                &self.0
            }

            /// True when `s` parses as this id kind.
            pub fn is_valid(s: &str) -> bool {
                s.parse::<Self>().is_ok()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", Self::PREFIX, hex::encode(self.0))
            }
        }

        impl FromStr for $name {
            type Err = Error;
            fn from_str(s: &str) -> Result<Self> {
                let bad = || Error::invalid_id($kind, s);
                let rest = s.strip_prefix(Self::PREFIX).ok_or_else(bad)?;
                if rest.len() != 16
                    || !rest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(bad());
                }
                let mut a = [0u8; 8];
                hex::decode_to_slice(rest, &mut a).map_err(|_| bad())?;
                Ok($name(a))
            }
        }
        string_serde!($name);
    };
}

hex_id!(
    /// A session id: `s_` + 16 lowercase hex characters.
    SessionId,
    "s_",
    "session"
);
hex_id!(
    /// A mail id: `m_` + 16 lowercase hex characters.
    MailId,
    "m_",
    "mail"
);
hex_id!(
    /// A task id: `t_` + 16 lowercase hex characters.
    TaskId,
    "t_",
    "task"
);
hex_id!(
    /// An inbox item id: `i_` + 16 lowercase hex characters.
    InboxItemId,
    "i_",
    "inbox item"
);

fn derive8(label: &[u8], scope: &str, request_id: &str) -> [u8; 8] {
    let h = blake2s(&[label, scope.as_bytes(), &[0], request_id.as_bytes()]);
    let mut a = [0u8; 8];
    a.copy_from_slice(&h[..8]);
    a
}

impl MailId {
    /// Derives the id of a mail from the sender's request (section 8: "The id comes from the sender's
    /// request id, so a retry stores the mail once"). `scope` is who sends (the session id, or the
    /// machine id for the owner); `request_id` is the local API request id the sender chose.
    /// `= "m_" + hex(BLAKE2s-256("smurg-mail-id" ‖ scope ‖ 0x00 ‖ request_id)[..8])`.
    pub fn derive(scope: &str, request_id: &str) -> Self {
        MailId(derive8(b"smurg-mail-id", scope, request_id))
    }
}

impl TaskId {
    /// Derives the id of a task from the sender's request, like [`MailId::derive`], with the label
    /// `"smurg-task-id"`.
    pub fn derive(scope: &str, request_id: &str) -> Self {
        TaskId(derive8(b"smurg-task-id", scope, request_id))
    }
}

/// An invite id: BLAKE2s-256("smurg-invite-id" ‖ secret)[..16], written as 32 lowercase hex characters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub struct InviteId([u8; 16]);

impl InviteId {
    /// The length in bytes.
    pub const LEN: usize = 16;

    /// Wraps 16 bytes.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        InviteId(bytes)
    }

    /// The 16 bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for InviteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl FromStr for InviteId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let m: MachineId = s.parse().map_err(|_| Error::invalid_id("invite", s))?;
        Ok(InviteId(m.0))
    }
}
string_serde!(InviteId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_id_round_trip() {
        let id = WorkspaceId::from_random_bytes([7; 16]);
        let s = id.to_string();
        assert!(s.starts_with("ws_"));
        assert_eq!(s.len(), 25);
        assert_eq!(s.parse::<WorkspaceId>().unwrap(), id);
        assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{s}\""));
        assert!("ws_short".parse::<WorkspaceId>().is_err());
        assert!("xx_BwcHBwcHBwcHBwcHBwcHBw".parse::<WorkspaceId>().is_err());
        // a 22-character body whose last character carries non-zero trailing bits is not canonical
        assert!("ws_BwcHBwcHBwcHBwcHBwcHBx".parse::<WorkspaceId>().is_err());
    }

    #[cfg(feature = "rand")]
    #[test]
    fn generated_ids_parse() {
        let w = WorkspaceId::generate().unwrap();
        assert_eq!(w.to_string().parse::<WorkspaceId>().unwrap(), w);
        let s = SessionId::generate().unwrap();
        assert_ne!(s, SessionId::generate().unwrap());
        assert!(SessionId::is_valid(&s.to_string()));
    }

    #[test]
    fn machine_id_from_key() {
        let key = [9u8; 32];
        let id = MachineId::from_noise_key(&key);
        assert_eq!(&id.as_bytes()[..], &blake2s(&[&key])[..16]);
        let s = id.to_string();
        assert_eq!(s.len(), 32);
        assert_eq!(s.parse::<MachineId>().unwrap(), id);
        assert!(s.to_uppercase().parse::<MachineId>().is_err());
        let low = MachineId::from_bytes([0; 16]);
        let high = MachineId::from_bytes([1; 16]);
        assert!(low.initiates_with(&high));
        assert!(!high.initiates_with(&low));
    }

    #[test]
    fn hex_ids() {
        let s = SessionId::from_random_bytes([0xab; 8]);
        assert_eq!(s.to_string(), "s_abababababababab");
        assert_eq!("s_abababababababab".parse::<SessionId>().unwrap(), s);
        assert!("m_abababababababab".parse::<SessionId>().is_err());
        assert!("s_ABABABABABABABAB".parse::<SessionId>().is_err());
        assert!("s_abab".parse::<SessionId>().is_err());
        let m = MailId::derive("s_abababababababab", "42");
        assert_eq!(m, MailId::derive("s_abababababababab", "42"));
        assert_ne!(m, MailId::derive("s_abababababababab", "43"));
        assert!(m.to_string().starts_with("m_"));
        assert!(TaskId::derive("a", "b").to_string().starts_with("t_"));
        let rt: MailId = rmp_serde::from_slice(&rmp_serde::to_vec(&m).unwrap()).unwrap();
        assert_eq!(rt, m);
    }

    #[test]
    fn user_id_rules() {
        assert!(UserId::new("google:1234").is_ok());
        assert!(UserId::new("").is_err());
        assert!(UserId::new("a b").is_err());
        assert!(UserId::new("x".repeat(129)).is_err());
    }
}
