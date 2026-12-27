//! `smurg-relay-worker`: the smurg relay as a Cloudflare Worker (DESIGN.md section 5), a workers-rs
//! shell around `smurg-relay-core`.
//!
//! - The fetch handler turns every request into a core [`CoreRequest`] and lets the core's router
//!   answer it. `GET /ws/<id>` and `GET /ws/own` are admitted by the core ([`Relay::admit`]) and
//!   then forwarded to the room's Durable Object with the admitted account, workspace and machine key
//!   in internal headers.
//! - [`WorkspaceRoom`]: one Durable Object per workspace, using the WebSocket Hibernation API. The
//!   room of one account's own computers is an object of the same class under another name
//!   ([`room_name`]), so it is never the object of a workspace claimed under the same id. Its
//!   in-memory state is never trusted to survive: what it knows about a socket is the socket's
//!   attachment, a [`SocketAttachment`] around the core's [`smurg_relay_core::SocketState`]. A new
//!   socket gets the admission challenge and waits as `Pending` (the ephemeral key and nonce are in the
//!   attachment, so a hibernation in between loses nothing); a Durable Object alarm closes it when the
//!   10 s pass without a proof. Every event rebuilds the core `Room` from the `Member` attachments of
//!   the open sockets (`Room::from_sockets`). `{"t":"ping"}` is answered by the runtime's
//!   auto-response, so pings never wake a hibernated room; that pong is the only thing besides the
//!   challenge a socket can get before its proof, and it carries nothing about the room.
//! - [`KvCell`]: one tiny Durable Object per storage key (a claim, a device login, a rate-limit
//!   window), behind the core's [`Storage`] trait. Single-threaded per key, so `put_if_absent` is
//!   atomic; an alarm deletes an entry when it expires.
//! - The OIDC token exchange goes out with `worker::Fetch`, with a 10 s cap.
//!
//! Configuration (wrangler.toml `[vars]` and secrets): `RELAY_ISSUER` (the public origin, required),
//! `RELAY_SIGNING_KEY` (secret, 64 hex characters, required), `RELAY_PREVIOUS_JWKS` (optional JSON
//! array of JWKs still published), `DEV_LOGIN` (`"1"` turns the dev login and `?token=` on; never in
//! production), `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` (secret) for Google login.

#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
mod wasm;

#[cfg(target_arch = "wasm32")]
pub use wasm::{KvCell, WorkspaceRoom};

/// The internal headers the Worker sets on the request it forwards to a room. A Durable Object is
/// reachable only through its namespace binding, so these cannot come from outside.
pub mod internal {
    /// The admitted account.
    pub const USER: &str = "x-smurg-user";
    /// The machine's X25519 public key from `?key=` (base64url), not proven yet.
    pub const MACHINE_KEY: &str = "x-smurg-machine-key";
    /// The workspace id (the room's name, part of the admission MAC).
    pub const WORKSPACE: &str = "x-smurg-workspace";
    /// The account that claimed the workspace; for an own room, the account itself.
    pub const OWNER_USER: &str = "x-smurg-owner-user";
    /// `"1"` for the room of one account's own computers; absent for a workspace's room.
    pub const OWN: &str = "x-smurg-own";
    /// What the account may do in the room (`smurg_relay_core::Access` as JSON).
    pub const ACCESS: &str = "x-smurg-access";
    /// The path of a request that only asks the room to look again at what its sockets may do.
    pub const RECHECK: &str = "/recheck";
}

/// The name of a room's Durable Object: the workspace id for a workspace's room, `own:<id>` for the
/// room of one account's own computers (the id is [`smurg_proto::ids::WorkspaceId::own_room`] of the
/// account). The two kinds never share a name, so they never share an object.
pub fn room_name(workspace: &smurg_proto::ids::WorkspaceId, own: bool) -> String {
    if own {
        format!("own:{workspace}")
    } else {
        workspace.to_string()
    }
}

/// The one operation on a [`KvCell`] (JSON body of its internal fetch).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CellOp {
    /// Read the value.
    Get,
    /// Replace the value.
    Put {
        /// The value.
        value: String,
        /// When it may be deleted, milliseconds.
        expires_at: Option<u64>,
    },
    /// Store the value unless a live one exists.
    PutIfAbsent {
        /// The value.
        value: String,
        /// When it may be deleted, milliseconds.
        expires_at: Option<u64>,
    },
    /// Delete the value.
    Delete,
    /// Store the value only when what is stored is still `old`. Never expires.
    Swap {
        /// What the caller read (`None`: nothing).
        old: Option<String>,
        /// The value.
        value: String,
    },
    /// Add to the number stored (0 when none); the answer's value is the new number. Never expires.
    Add {
        /// How much.
        by: u64,
    },
}

/// A [`KvCell`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CellReply {
    /// The value (`get`), or the new number (`add`).
    #[serde(default)]
    pub value: Option<String>,
    /// Whether it was stored (`put_if_absent`, `swap`).
    #[serde(default)]
    pub stored: bool,
}

/// What a cell stores.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CellEntry {
    /// The value.
    pub value: String,
    /// When it may be deleted, milliseconds.
    pub expires_at: Option<u64>,
}

impl CellEntry {
    /// True when the entry still counts at `now_ms`.
    pub fn live(&self, now_ms: u64) -> bool {
        self.expires_at.is_none_or(|e| e > now_ms)
    }
}

/// What a room socket carries as its hibernation attachment: the core's state of the socket (waiting
/// for its proof, in the room, or gone once it was refused, replaced or closed) and the workspace's
/// claimant. The pending state holds the relay's ephemeral private key: it is never logged.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SocketAttachment {
    /// The core's view of the socket.
    pub state: smurg_relay_core::SocketState,
    /// The account that claimed the workspace; for an own room, the account itself.
    pub owner_user: smurg_proto::ids::UserId,
    /// True in the room of one account's own computers (missing in attachments written before there
    /// were such rooms: a workspace's room).
    #[serde(default)]
    pub own: bool,
    /// The workspace (missing in attachments written before there was a plan, whose sockets are never
    /// asked about again).
    #[serde(default)]
    pub workspace: Option<smurg_proto::ids::WorkspaceId>,
}

impl SocketAttachment {
    /// True when a socket of this attachment may share a room with one of `other`: both in a
    /// workspace's room, or both in the own room of the same account. A Durable Object checks it
    /// before a socket joins, so a mistake in the routing cannot mix own rooms and workspace rooms, or
    /// two accounts' own rooms.
    pub fn same_room(&self, other: &SocketAttachment) -> bool {
        self.own == other.own && (!self.own || self.owner_user == other.owner_user)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_ops_json() {
        let op = CellOp::PutIfAbsent {
            value: "v".into(),
            expires_at: Some(5),
        };
        let s = serde_json::to_string(&op).unwrap();
        assert_eq!(s, r#"{"op":"put_if_absent","value":"v","expires_at":5}"#);
        assert_eq!(serde_json::from_str::<CellOp>(&s).unwrap(), op);
        assert_eq!(
            serde_json::from_str::<CellOp>(r#"{"op":"get"}"#).unwrap(),
            CellOp::Get
        );
        assert_eq!(
            serde_json::to_string(&CellOp::Add { by: 1 }).unwrap(),
            r#"{"op":"add","by":1}"#
        );
        assert_eq!(
            serde_json::to_string(&CellOp::Swap {
                old: None,
                value: "v".into()
            })
            .unwrap(),
            r#"{"op":"swap","old":null,"value":"v"}"#
        );
        let e = CellEntry {
            value: "v".into(),
            expires_at: Some(10),
        };
        assert!(e.live(9) && !e.live(10));
    }

    #[test]
    fn own_rooms_have_their_own_objects() {
        use smurg_proto::ids::{UserId, WorkspaceId};
        let ann: UserId = "dev:ann@example.com".parse().unwrap();
        let id = WorkspaceId::own_room(&ann);
        // a workspace claimed under the same id gets another object
        assert_eq!(room_name(&id, false), id.to_string());
        assert_eq!(room_name(&id, true), format!("own:{id}"));
        assert_ne!(room_name(&id, true), room_name(&id, false));
        // no workspace id parses as an own room's name
        assert!(room_name(&id, true).parse::<WorkspaceId>().is_err());
    }

    #[test]
    fn attachments_tell_the_rooms_apart() {
        use smurg_proto::ids::UserId;
        let ann: UserId = "dev:ann@example.com".parse().unwrap();
        let bob: UserId = "dev:bob@example.com".parse().unwrap();
        let att = |owner: &UserId, own| SocketAttachment {
            state: smurg_relay_core::SocketState::Gone,
            owner_user: owner.clone(),
            own,
            workspace: None,
        };
        assert!(att(&ann, true).same_room(&att(&ann, true)));
        assert!(!att(&ann, true).same_room(&att(&bob, true)));
        assert!(!att(&ann, true).same_room(&att(&ann, false)));
        assert!(!att(&ann, false).same_room(&att(&ann, true)));
        assert!(att(&ann, false).same_room(&att(&bob, false)));
        // an attachment from before own rooms is a workspace room's
        let old = serde_json::json!({"state": {"s": "gone"}, "owner_user": "dev:ann@example.com"});
        let back: SocketAttachment = serde_json::from_value(old).unwrap();
        assert_eq!(back, att(&ann, false));
        let v = serde_json::to_value(att(&ann, true)).unwrap();
        assert_eq!(v["own"], true);
    }
}
