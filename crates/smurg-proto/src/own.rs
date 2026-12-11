//! Messages between the computers of one account (section 6a).
//!
//! Every computer that is logged in to an account connects to that account's room at the relay
//! ([`crate::relay::paths::OWN_ROOM`]). Two of them keep one Noise channel, made exactly like a
//! workspace's channel (section 6) with [`crate::ids::WorkspaceId::own_room`] in the place of the
//! workspace id. Inside it they say [`OwnMsg`]s:
//!
//! - the [`OwnHello`], first, from both sides: versions, the computer's name and an identity token of
//!   the relay (the proof that the key belongs to a computer of this account);
//! - [`OwnMsg::Info`], once the other side's hello was checked and whenever it changes: what the
//!   computer lets the other one do, and its workspaces (none for a computer it does not let in);
//! - local API lines (section 11): one computer's app drives the other computer's daemon. The side
//!   that asks numbers a connection, sends request lines ([`OwnMsg::ToHost`]) and gets the response and
//!   event lines back ([`OwnMsg::ToApp`]), each cut into pieces of at most [`OWN_CHUNK`] bytes.

use crate::error::{Error, Result};
use crate::ids::WorkspaceId;
use crate::types::is_clean_line;
use serde::{Deserialize, Serialize};

/// The number of this part of the protocol, sent in [`OwnHello::protocol`]. Unequal numbers close the
/// channel.
pub const OWN_PROTOCOL: u32 = 1;

/// The largest message on a channel between two computers of one account.
pub const MAX_OWN_MESSAGE: usize = 512 * 1024;
/// The most bytes of a local API line in one message.
pub const OWN_CHUNK: usize = 256 * 1024;
/// The most workspaces a hello or an [`OwnMsg::Info`] names.
pub const MAX_OWN_WORKSPACES: usize = 256;
/// The most local API connections one computer keeps open on another.
pub const MAX_OWN_CONNECTIONS: usize = 16;

/// What a computer lets another computer of its account do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum OwnAccess {
    /// It may use the computer's local API as its owner.
    Allowed,
    /// It waits for the owner's word on that computer (`smurg computers allow`).
    Waiting,
    /// The owner blocked it on that computer (`smurg computers block`).
    Blocked,
    /// That computer lets no other computer in (`smurg settings --own-computers off`).
    Off,
}

impl OwnAccess {
    /// True for [`OwnAccess::Allowed`].
    pub fn allowed(self) -> bool {
        self == OwnAccess::Allowed
    }
}

/// A workspace of a computer, as it tells the account's other computers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OwnWorkspace {
    /// The id.
    pub id: WorkspaceId,
    /// The name.
    pub name: String,
    /// The folder on that computer.
    pub folder: String,
}

impl OwnWorkspace {
    /// True when the name and the folder are text that can be shown (one line each, no controls).
    pub fn is_clean(&self) -> bool {
        is_clean_line(&self.name, 200) && is_clean_line(&self.folder, 4096)
    }
}

/// The first message on a channel, from both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnHello {
    /// [`OWN_PROTOCOL`].
    pub protocol: u32,
    /// The smurg version.
    pub version: String,
    /// The computer's local API number ([`crate::local::LOCAL_API`]).
    pub api: u32,
    /// The computer's name.
    pub name: String,
    /// An identity token of the relay for this computer's key, with the audience
    /// [`crate::relay::own_audience`] of the account.
    pub identity_token: String,
}

/// A message on a channel between two computers of one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum OwnMsg {
    /// The hello.
    Hello(OwnHello),
    /// What this computer lets the receiver do, and its workspaces: after the receiver's hello was
    /// checked, and again whenever one of the two changes.
    Info {
        /// What this computer lets the receiver do now.
        lets_you: OwnAccess,
        /// This computer's workspaces now; none unless `lets_you` is [`OwnAccess::Allowed`].
        workspaces: Vec<OwnWorkspace>,
    },
    /// A piece of a request line, for the local API of the receiving computer. The first piece of a
    /// connection number the receiver does not know opens that connection.
    ToHost {
        /// The connection, numbered by the sender.
        conn: u64,
        /// More pieces of this line follow.
        more: bool,
        /// The bytes.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// A piece of a response or event line, from the local API of the sending computer.
    ToApp {
        /// The connection, as the other side numbered it.
        conn: u64,
        /// More pieces of this line follow.
        more: bool,
        /// The bytes.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// The side that opened a connection closes it.
    CloseHost {
        /// The connection.
        conn: u64,
    },
    /// The side that serves a connection closes it, or refuses to open it.
    CloseApp {
        /// The connection.
        conn: u64,
        /// Why, in words for the person.
        reason: String,
    },
}

impl OwnMsg {
    /// MessagePack with named fields.
    pub fn encode(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec_named(self).map_err(Error::encode)
    }

    /// Parses [`OwnMsg::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        rmp_serde::from_slice(bytes).map_err(Error::decode)
    }
}

/// Cuts a local API line into the pieces of [`OwnMsg::ToHost`] or [`OwnMsg::ToApp`]: `(more, bytes)`,
/// each at most [`OWN_CHUNK`] bytes; an empty line is one empty piece.
pub fn line_pieces(line: &[u8]) -> impl Iterator<Item = (bool, &[u8])> {
    let n = line.len().div_ceil(OWN_CHUNK).max(1);
    (0..n).map(move |i| {
        let from = i * OWN_CHUNK;
        let to = (from + OWN_CHUNK).min(line.len());
        (i + 1 < n, &line[from..to])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let ws = WorkspaceId::from_random_bytes([7; 16]);
        let all = [
            OwnMsg::Hello(OwnHello {
                protocol: OWN_PROTOCOL,
                version: "0.8.6".into(),
                api: 2,
                name: "laptop".into(),
                identity_token: "a.b.c".into(),
            }),
            OwnMsg::Info {
                lets_you: OwnAccess::Allowed,
                workspaces: vec![OwnWorkspace {
                    id: ws,
                    name: "proj".into(),
                    folder: "/home/ann/proj".into(),
                }],
            },
            OwnMsg::ToHost {
                conn: 3,
                more: true,
                data: b"{\"id\":1".to_vec(),
            },
            OwnMsg::ToApp {
                conn: 3,
                more: false,
                data: vec![],
            },
            OwnMsg::CloseHost { conn: 3 },
            OwnMsg::CloseApp {
                conn: 3,
                reason: "blocked".into(),
            },
        ];
        for m in all {
            assert_eq!(OwnMsg::decode(&m.encode().unwrap()).unwrap(), m);
        }
        assert!(OwnMsg::decode(b"\x81\xa1t\xa4nope").is_err());
    }

    #[test]
    fn a_line_is_cut_into_pieces_that_join_to_the_line() {
        for len in [0, 1, OWN_CHUNK - 1, OWN_CHUNK, OWN_CHUNK + 1, 3 * OWN_CHUNK] {
            let line: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let pieces: Vec<(bool, &[u8])> = line_pieces(&line).collect();
            assert!(pieces.iter().all(|(_, p)| p.len() <= OWN_CHUNK), "{len}");
            // Only the last piece says that nothing follows.
            let (last, before) = pieces.split_last().unwrap();
            assert!(!last.0 && before.iter().all(|(more, _)| *more), "{len}");
            assert_eq!(pieces.concat_bytes(), line, "{len}");
        }
    }

    trait Concat {
        fn concat_bytes(&self) -> Vec<u8>;
    }

    impl Concat for Vec<(bool, &[u8])> {
        fn concat_bytes(&self) -> Vec<u8> {
            self.iter().flat_map(|(_, p)| p.iter().copied()).collect()
        }
    }

    #[test]
    fn a_workspace_with_control_characters_is_not_clean() {
        let ws = WorkspaceId::from_random_bytes([7; 16]);
        let ok = OwnWorkspace {
            id: ws,
            name: "proj".into(),
            folder: "/srv/proj".into(),
        };
        assert!(ok.is_clean());
        assert!(
            !OwnWorkspace {
                name: "pro\u{1b}[2Jj".into(),
                ..ok.clone()
            }
            .is_clean()
        );
        assert!(
            !OwnWorkspace {
                folder: "/srv/\u{202e}proj".into(),
                ..ok
            }
            .is_clean()
        );
    }
}
