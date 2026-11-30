//! `smurg-relay-worker`: the smurg relay as a Cloudflare Worker (DESIGN.md section 5), a workers-rs
//! shell around `smurg-relay-core`.
//!
//! - The fetch handler turns every request into a core [`CoreRequest`] and lets the core's router
//!   answer it. `GET /ws/<id>` is admitted by the core ([`Relay::admit`]) and then forwarded to the
//!   room's Durable Object with the admitted account, workspace and machine key in internal headers.
//! - [`WorkspaceRoom`]: one Durable Object per workspace, using the WebSocket Hibernation API. Its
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
    /// The account that claimed the workspace.
    pub const OWNER_USER: &str = "x-smurg-owner-user";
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
}

/// A [`KvCell`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CellReply {
    /// The value (`get`).
    #[serde(default)]
    pub value: Option<String>,
    /// Whether it was stored (`put_if_absent`).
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
    /// The account that claimed the workspace.
    pub owner_user: smurg_proto::ids::UserId,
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
        let e = CellEntry {
            value: "v".into(),
            expires_at: Some(10),
        };
        assert!(e.live(9) && !e.live(10));
    }
}
