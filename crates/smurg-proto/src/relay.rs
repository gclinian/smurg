//! The relay protocol (section 5) and the relay's tokens (section 4).
//!
//! - [`RelayMsg`] / [`MachineMsg`]: the JSON control messages of the room socket (text frames), tagged
//!   by `t`.
//! - [`encode_frame`] / [`decode_frame`]: binary frames, `<16-byte machine id><payload>`.
//! - The admission proof ([`admission_mac`], [`admission_verify`]): before a socket joins a room the
//!   machine proves that it holds the X25519 private key behind its machine id.
//! - HTTP request and response bodies, and the path helpers.
//! - The limits as constants.
//! - [`IdentityClaims`], [`SessionClaims`] and the EdDSA JWT helpers [`jwt_sign`], [`jwt_verify`],
//!   [`jwt_verify_jwks`] with the JWKS types [`Jwks`] / [`Jwk`].
//!
//! This module has no I/O, no `snow` and no randomness, so it builds for `wasm32-unknown-unknown` with
//! `--no-default-features`.

use crate::b64;
use crate::error::{Error, Result};
use crate::ids::{MachineId, UserId, WorkspaceId};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The header with the reason of a refused room socket: the client libraries drop the body of a refused
/// upgrade.
pub const REASON_HEADER: &str = "smurg-reason";

// ---------------------------------------------------------------------------------------------------
// Limits

/// The most machines connected to one room.
pub const MAX_MACHINES_PER_ROOM: usize = 64;
/// The most machines of one account connected to one room (each browser of the account is one too).
pub const MAX_MACHINES_PER_ACCOUNT: usize = 16;
/// The largest binary or text frame, including the 16-byte machine id: 1 MiB.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// The largest payload of a binary frame.
pub const MAX_FRAME_PAYLOAD: usize = MAX_FRAME_BYTES - MachineId::LEN;
/// The lifetime of an identity token, in seconds.
pub const IDENTITY_TOKEN_TTL_SECS: u64 = 300;
/// The lifetime of a session token, in seconds (30 days).
pub const SESSION_TOKEN_TTL_SECS: u64 = 30 * 24 * 3600;
/// The lifetime of a device code, in seconds.
pub const DEVICE_CODE_TTL_SECS: u64 = 600;
/// The poll interval the relay asks for, in seconds.
pub const DEVICE_POLL_INTERVAL_SECS: u64 = 5;
/// The allowed clock difference when checking `exp`, in seconds.
pub const CLOCK_LEEWAY_SECS: u64 = 30;
/// The largest JWT the verifier looks at, in bytes.
pub const MAX_TOKEN_BYTES: usize = 8 * 1024;
/// The audience of session tokens.
pub const SESSION_AUDIENCE: &str = "smurg:session";

/// `bye` code: a newer connection that proved the same machine key replaced this one.
pub const BYE_REPLACED: u16 = 4001;
/// `bye` code: the machine id is connected under another account. No longer sent: since the admission
/// proof only the key holder reaches the room, so a newer proven connection replaces the old one
/// whatever its account ([`BYE_REPLACED`]). Kept so the number is never reused.
pub const BYE_MACHINE_TAKEN: u16 = 4002;
/// `bye` code: the room has [`MAX_MACHINES_PER_ROOM`] machines.
pub const BYE_ROOM_FULL: u16 = 4003;
/// `bye` code: the account has [`MAX_MACHINES_PER_ACCOUNT`] machines in the room.
pub const BYE_ACCOUNT_FULL: u16 = 4004;
/// `bye` code: a frame was larger than [`MAX_FRAME_BYTES`] or malformed.
pub const BYE_BAD_FRAME: u16 = 4005;
/// `bye` code: the token expired or is invalid, or the admission proof was wrong or missing.
pub const BYE_UNAUTHORIZED: u16 = 4006;
/// `bye` code: the relay is shutting the room down.
pub const BYE_GOING_AWAY: u16 = 4007;
/// `bye` code: the workspace is not shared now. Its owner's plan allows no more, or its owner's smurg
/// has not said who the members are (a relay with a plan only).
pub const BYE_SHARING_STOPPED: u16 = 4008;
/// The reasons that come with [`BYE_SHARING_STOPPED`] and, for a machine, with the refused upgrade
/// ([`REASON_HEADER`]).
pub const NOT_SHARED: &str = "this workspace is not shared now: ask its owner to look at their plan";
/// See [`NOT_SHARED`]: nobody has told the relay who the members are.
pub const NOT_SHARED_TOO_OLD: &str =
    "the smurg of this workspace's owner is too old to share it: ask them to update it";
/// `bye` code: the account is not a member. It may talk to the owner's machines for a short while, to
/// join, and that is over (a relay with a plan only).
pub const BYE_NOT_A_MEMBER: u16 = 4009;

/// How long the relay waits for [`MachineMsg::Prove`] after sending [`RelayMsg::Challenge`], seconds.
pub const ADMISSION_TIMEOUT_SECS: u64 = 10;

/// The identity token audience for a workspace: `"smurg:<workspaceId>"`.
pub fn identity_audience(workspace: &WorkspaceId) -> String {
    format!("smurg:{workspace}")
}

// ---------------------------------------------------------------------------------------------------
// Room socket control messages

/// A machine in the room, as the relay reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPresence {
    /// The machine id the machine connected with.
    pub machine: MachineId,
    /// The account it connected with.
    pub user: UserId,
    /// True when the account is the one that claimed the workspace.
    pub owner: bool,
}

/// A control message from the relay to a machine (JSON text frame, tagged by `t`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum RelayMsg {
    /// The first message on a new socket, before anything else: the machine must answer with
    /// [`MachineMsg::Prove`] within [`ADMISSION_TIMEOUT_SECS`].
    #[serde(rename = "challenge")]
    Challenge {
        /// The relay's ephemeral X25519 public key for this socket.
        relay_key: Bytes32,
        /// 32 random bytes.
        nonce: Bytes32,
    },
    /// First message after the admission proof was accepted.
    #[serde(rename = "hello")]
    Hello {
        /// The machine id of this connection.
        you: MachineId,
        /// The account that claimed the workspace.
        owner_user: UserId,
        /// The other machines connected now.
        peers: Vec<PeerPresence>,
        /// Sent to the owner's machines by a relay with a plan: the one that holds the workspace key
        /// tells the relay who the members are ([`MembersReport`]), now and after every change.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        report_members: bool,
    },
    /// A machine connected.
    #[serde(rename = "peer.online")]
    PeerOnline {
        /// Its machine id.
        machine: MachineId,
        /// Its account.
        user: UserId,
        /// True when its account claimed the workspace.
        owner: bool,
    },
    /// A machine disconnected.
    #[serde(rename = "peer.offline")]
    PeerOffline {
        /// Its machine id.
        machine: MachineId,
    },
    /// A binary frame was dropped because its destination is not connected.
    #[serde(rename = "unreachable")]
    Unreachable {
        /// The destination.
        machine: MachineId,
    },
    /// The answer to [`MachineMsg::Ping`].
    #[serde(rename = "pong")]
    Pong,
    /// The relay closes the socket (the `BYE_*` codes).
    #[serde(rename = "bye")]
    Bye {
        /// The close code.
        code: u16,
        /// A human-readable reason.
        reason: String,
    },
}

/// A control message from a machine to the relay (JSON text frame, tagged by `t`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum MachineMsg {
    /// Keep-alive; the relay answers [`RelayMsg::Pong`].
    #[serde(rename = "ping")]
    Ping,
    /// The answer to [`RelayMsg::Challenge`]: [`admission_mac`] computed with the machine's static
    /// private key.
    #[serde(rename = "prove")]
    Prove {
        /// The MAC.
        mac: Bytes32,
    },
}

impl RelayMsg {
    /// The JSON text.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(Error::encode)
    }
    /// Parses JSON text.
    pub fn from_json(s: &str) -> Result<Self> {
        if s.len() > MAX_FRAME_BYTES {
            return Err(Error::TooLarge("control frame".into()));
        }
        serde_json::from_str(s).map_err(Error::decode)
    }
}

impl MachineMsg {
    /// The JSON text.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(Error::encode)
    }
    /// Parses JSON text.
    pub fn from_json(s: &str) -> Result<Self> {
        if s.len() > MAX_FRAME_BYTES {
            return Err(Error::TooLarge("control frame".into()));
        }
        serde_json::from_str(s).map_err(Error::decode)
    }
}

// ---------------------------------------------------------------------------------------------------
// The admission proof

/// 32 bytes written as base64url without padding in JSON (keys, nonces and MACs of the admission).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Bytes32(pub [u8; 32]);

impl Bytes32 {
    /// The base64url text.
    pub fn to_base64url(&self) -> String {
        b64::url_encode(&self.0)
    }
    /// Parses base64url text of exactly 32 bytes.
    pub fn from_base64url(s: &str) -> Result<Self> {
        if s.len() != 43 {
            return Err(Error::Decode("expected 32 bytes as base64url".into()));
        }
        let v = b64::url_decode(s)?;
        let a: [u8; 32] = v
            .try_into()
            .map_err(|_| Error::Decode("expected 32 bytes as base64url".into()))?;
        Ok(Bytes32(a))
    }
}

impl std::fmt::Debug for Bytes32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bytes32({})", self.to_base64url())
    }
}

impl Serialize for Bytes32 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_base64url())
    }
}

impl<'de> Deserialize<'de> for Bytes32 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Bytes32::from_base64url(&s).map_err(serde::de::Error::custom)
    }
}

/// The domain string at the start of every admission MAC input.
pub const ADMISSION_MAC_DOMAIN: &[u8] = b"smurg-relay-admission/1";
/// The domain string of the key derivation from the X25519 shared secret.
pub const ADMISSION_KEY_DOMAIN: &[u8] = b"smurg-relay-admission-key/1";

/// The X25519 public key of a private key (the same clamping as the Noise static key).
pub fn x25519_public_key(secret: &[u8; 32]) -> [u8; 32] {
    let s = x25519_dalek::StaticSecret::from(*secret);
    x25519_dalek::PublicKey::from(&s).to_bytes()
}

fn admission_keyed(
    own_secret: &[u8; 32],
    their_public: &[u8; 32],
    workspace: &WorkspaceId,
    nonce: &[u8; 32],
    machine_key: &[u8; 32],
    relay_key: &[u8; 32],
) -> Result<blake2::Blake2sMac256> {
    use blake2::digest::{KeyInit, Mac};
    let secret = x25519_dalek::StaticSecret::from(*own_secret);
    let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(*their_public));
    // A low-order public key gives an all-zero shared secret that anyone can compute.
    if !shared.was_contributory() {
        return Err(Error::BadSignature("the X25519 key is of low order".into()));
    }
    let key = crate::hash::blake2s(&[ADMISSION_KEY_DOMAIN, shared.as_bytes()]);
    let mut mac = blake2::Blake2sMac256::new_from_slice(&key)
        .map_err(|_| Error::BadSignature("bad MAC key length".into()))?;
    mac.update(ADMISSION_MAC_DOMAIN);
    mac.update(workspace.as_bytes());
    mac.update(nonce);
    mac.update(machine_key);
    mac.update(relay_key);
    Ok(mac)
}

/// The admission MAC (DESIGN.md section 5): BLAKE2s-256 keyed MAC with key
/// `BLAKE2s-256(ADMISSION_KEY_DOMAIN ‖ X25519(own_secret, their_public))` over
/// `ADMISSION_MAC_DOMAIN ‖ workspace id (16 bytes) ‖ nonce ‖ machine public key ‖ relay public key`.
///
/// One function for both sides: the machine calls it with its static private key and the relay's
/// ephemeral public key, the relay with its ephemeral private key and the machine's public key; the
/// X25519 result is the same. Fails for a low-order key (an all-zero shared secret).
pub fn admission_mac(
    own_secret: &[u8; 32],
    their_public: &[u8; 32],
    workspace: &WorkspaceId,
    nonce: &[u8; 32],
    machine_key: &[u8; 32],
    relay_key: &[u8; 32],
) -> Result<[u8; 32]> {
    use blake2::digest::Mac;
    let mac = admission_keyed(own_secret, their_public, workspace, nonce, machine_key, relay_key)?;
    let out = mac.finalize().into_bytes();
    let mut a = [0u8; 32];
    a.copy_from_slice(&out);
    Ok(a)
}

/// The relay's check of a [`MachineMsg::Prove`]: true when `mac` is [`admission_mac`] of these values,
/// compared in constant time. False for a low-order key.
pub fn admission_verify(
    relay_secret: &[u8; 32],
    machine_key: &[u8; 32],
    workspace: &WorkspaceId,
    nonce: &[u8; 32],
    mac: &[u8; 32],
) -> bool {
    use blake2::digest::Mac;
    let relay_key = x25519_public_key(relay_secret);
    match admission_keyed(
        relay_secret,
        machine_key,
        workspace,
        nonce,
        machine_key,
        &relay_key,
    ) {
        Ok(m) => m.verify_slice(mac).is_ok(),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------------------------------
// Binary frames

/// Builds a binary frame `<16-byte machine id><payload>`. A machine puts the destination's id; the
/// relay rewrites it to the source's id before forwarding.
pub fn encode_frame(machine: &MachineId, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(Error::TooLarge(format!(
            "frame payload of {} bytes",
            payload.len()
        )));
    }
    let mut f = Vec::with_capacity(MachineId::LEN + payload.len());
    f.extend_from_slice(machine.as_bytes());
    f.extend_from_slice(payload);
    Ok(f)
}

/// Splits a binary frame into the machine id and the payload. Rejects frames shorter than 16 bytes or
/// longer than [`MAX_FRAME_BYTES`].
pub fn decode_frame(frame: &[u8]) -> Result<(MachineId, &[u8])> {
    if frame.len() > MAX_FRAME_BYTES {
        return Err(Error::TooLarge(format!("frame of {} bytes", frame.len())));
    }
    if frame.len() < MachineId::LEN {
        return Err(Error::Framing("frame shorter than a machine id".into()));
    }
    let (id, payload) = frame.split_at(MachineId::LEN);
    let mut a = [0u8; MachineId::LEN];
    a.copy_from_slice(id);
    Ok((MachineId::from_bytes(a), payload))
}

/// Replaces the machine id of a frame in place (what the relay does: destination in, source out).
pub fn rewrite_frame(frame: &mut [u8], machine: &MachineId) -> Result<()> {
    if frame.len() < MachineId::LEN {
        return Err(Error::Framing("frame shorter than a machine id".into()));
    }
    frame[..MachineId::LEN].copy_from_slice(machine.as_bytes());
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// HTTP

/// HTTP paths of the relay.
pub mod paths {
    /// `POST`: start the device-code flow.
    pub const DEVICE_START: &str = "/api/device/start";
    /// `POST`: poll the device-code flow.
    pub const DEVICE_POLL: &str = "/api/device/poll";
    /// `GET`: the browser page that completes a device code (`/device?code=…`).
    pub const DEVICE_PAGE: &str = "/device";
    /// `POST`: the dev relay's login (only with `DEV_LOGIN=1`).
    pub const DEV_LOGIN: &str = "/api/dev/login";
    /// `POST` (bearer): claim a workspace id.
    pub const WORKSPACES: &str = "/api/workspaces";
    /// `POST`: who the members of a workspace are ([`super::MembersReport`]).
    pub const MEMBERS: &str = "/api/workspaces/members";
    /// `POST`: a place for a workspace that is about to be shared ([`super::PlaceRequest`]).
    pub const PLACE: &str = "/api/workspaces/place";
    /// `GET`: the account's plan ([`super::PlanResponse`]).
    pub const PLAN: &str = "/api/plan";
    /// `POST`, only from a page of the web app, like all below: a page to pay on
    /// ([`super::CheckoutRequest`]).
    pub const PLAN_CHECKOUT: &str = "/api/plan/checkout";
    /// `POST`: asks the payment service again and answers like [`PLAN`].
    pub const PLAN_REFRESH: &str = "/api/plan/refresh";
    /// `POST`: how many workspaces the subscription pays for ([`super::PlacesRequest`]).
    pub const PLAN_PLACES: &str = "/api/plan/places";
    /// `POST`: stop or go on sharing one workspace ([`super::SharingRequest`]).
    pub const PLAN_SHARING: &str = "/api/plan/sharing";
    /// `POST`: ends the subscription with its period, or takes that back ([`super::CancelRequest`]).
    pub const PLAN_CANCEL: &str = "/api/plan/cancel";
    /// `POST`: the payment service's page with the bills and the card ([`super::PageResponse`]).
    pub const PLAN_PORTAL: &str = "/api/plan/portal";
    /// `POST`: the payment service's word that something changed.
    pub const POLAR_WEBHOOK: &str = "/api/polar/webhook";
    /// `POST` (bearer): get an identity token.
    pub const IDENTITY: &str = "/api/identity";
    /// `GET`: the relay's public keys.
    pub const JWKS: &str = "/.well-known/jwks.json";
    /// `GET`: prefix of the join page (`/join/<workspace id>`).
    pub const JOIN_PREFIX: &str = "/join/";
    /// `GET`: prefix of the room socket (`/ws/<workspace id>?key=<machine public key>`).
    pub const WS_PREFIX: &str = "/ws/";
    /// `GET` (bearer): the room socket of the caller's own computers (`/ws/own?key=<machine public
    /// key>`, section 6a). `own` is no workspace id, so a relay without these rooms answers `404`.
    pub const OWN_ROOM: &str = "/ws/own";
    /// `POST` (bearer): get an identity token for the room of the caller's own computers.
    pub const OWN_IDENTITY: &str = "/api/identity/own";
    /// `GET`: the account of the caller (`MeResponse`).
    pub const ME: &str = "/api/me";
    /// `POST`: give a workspace a code (its owner's account only), replacing the one it had.
    pub const CODES: &str = "/api/codes";
    /// `GET`: prefix of the lookup of a code or a workspace id (`/api/codes/<code or ws_...>`).
    pub const CODES_PREFIX: &str = "/api/codes/";
    /// `POST`: take the code of a workspace away (its owner's account only).
    pub const CODES_REMOVE: &str = "/api/codes/remove";
    /// `GET`: the login for the web app; `?return_to=` is a page of an allowed web origin.
    pub const WEB_LOGIN: &str = "/auth/web";
    /// `POST`: clears the browser's login.
    pub const LOGOUT: &str = "/auth/logout";
}

/// The path and query of the room socket of an account's own computers: `/ws/own?key=<the machine's
/// X25519 public key, base64url>` (plus `&token=…` for the dev relay). The relay puts the socket into
/// the room of the bearer's account and of no other; the admission proof is the one of a workspace's
/// room, with [`WorkspaceId::own_room`] in the place of the workspace id.
pub fn own_ws_path(machine_key: &[u8; 32], token: Option<&str>) -> String {
    let key = b64::url_encode(machine_key);
    match token {
        Some(t) => format!("{}?key={key}&token={t}", paths::OWN_ROOM),
        None => format!("{}?key={key}", paths::OWN_ROOM),
    }
}

/// The audience of an identity token for the room of an account's own computers: `smurg:own:<user
/// id>`. No workspace's audience ([`identity_audience`]) can be equal to it.
pub fn own_audience(user: &UserId) -> String {
    format!("smurg:own:{user}")
}

/// The room socket path and query: `/ws/<workspace_id>?key=<the machine's X25519 public key,
/// base64url>` (plus `&token=…` for the dev relay when `token` is given; production sends the bearer
/// in `Authorization`). The relay derives the machine id from the key
/// ([`MachineId::from_noise_key`]) and admits the socket only after the proof of possession.
pub fn ws_path(workspace: &WorkspaceId, machine_key: &[u8; 32], token: Option<&str>) -> String {
    let key = b64::url_encode(machine_key);
    match token {
        Some(t) => format!("{}{workspace}?key={key}&token={t}", paths::WS_PREFIX),
        None => format!("{}{workspace}?key={key}", paths::WS_PREFIX),
    }
}

/// Response of `POST /api/device/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStartResponse {
    /// The secret code the client polls with.
    pub device_code: String,
    /// The short code the person types or sees.
    pub user_code: String,
    /// The page to open (`<relay>/device?code=<user_code>`).
    pub verification_uri: String,
    /// Seconds between polls.
    pub interval: u64,
}

/// Body of `POST /api/device/poll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePollRequest {
    /// From [`DeviceStartResponse::device_code`].
    pub device_code: String,
}

/// Response of `POST /api/device/poll`: `{session_token}` or `{pending: true}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DevicePollResponse {
    /// The login is complete.
    Done {
        /// The session token.
        session_token: String,
    },
    /// Not yet.
    Pending {
        /// Always `true`.
        pending: bool,
    },
}

/// Body of `POST /api/dev/login`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevLoginRequest {
    /// The display name.
    pub name: String,
    /// The email (also the account key of the dev relay).
    pub email: String,
}

/// Response of `POST /api/dev/login` (and the done form of a device poll).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTokenResponse {
    /// The session token.
    pub session_token: String,
}

/// Body of `POST /api/workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimWorkspaceRequest {
    /// The id to claim.
    pub workspace_id: WorkspaceId,
}

/// Response of `POST /api/workspaces` (`200` when claimed now or already by the caller; `409` with an
/// [`HttpError`] when another account holds it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimWorkspaceResponse {
    /// The id.
    pub workspace_id: WorkspaceId,
    /// The claimant (the caller).
    pub owner_user: UserId,
}

/// The body of [`paths::MEMBERS`]: who the members of a workspace are, from the machine that signs its
/// roster. It names nobody: each account is a hash ([`member_hash`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembersReport {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// The version of the roster this comes from; the relay takes no older one.
    pub version: u64,
    /// The accounts, without the owner's, that have a machine in the roster.
    pub members: Vec<String>,
    /// The workspace was deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

/// The answer to a [`MembersReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembersReportResponse {
    /// True when other accounts may be in the workspace's room.
    pub sharing: bool,
}

/// The body of [`paths::PLACE`]: the owner's machine asks before it lets the first other account in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceRequest {
    /// The workspace.
    pub workspace_id: WorkspaceId,
}

/// The answer to a [`PlaceRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlaceResponse {
    /// True: the workspace may be shared, and its place is kept for a few minutes.
    pub granted: bool,
    /// Why not, one of the [`no_place`] words (new ones may come).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Why a workspace gets no place ([`PlaceResponse::reason`]).
pub mod no_place {
    /// The trial has its most shared workspaces.
    pub const TRIAL_FULL: &str = "trial_full";
    /// The trial is over and there is no subscription.
    pub const TRIAL_OVER: &str = "trial_over";
    /// Every place of the subscription is taken.
    pub const PLAN_FULL: &str = "plan_full";
    /// The subscription ended, or could not be charged for too long.
    pub const UNPAID: &str = "unpaid";
    /// The owner stopped sharing this workspace.
    pub const STOPPED: &str = "stopped";
}

/// Where an account stands ([`PlanResponse::state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum PlanState {
    /// This relay has no plan: everything is allowed.
    None,
    /// The plan starts later: until then everything is allowed.
    Later,
    /// The account pays nothing and has no limit.
    Free,
    /// The account never shared a workspace: its trial starts when it does.
    New,
    /// In the trial.
    Trial,
    /// A subscription.
    Paid,
    /// A subscription whose last charge failed; sharing goes on for some days.
    PastDue,
    /// The trial or the subscription is over: nothing is shared.
    Over,
}

/// The answer of [`paths::PLAN`]. Times are milliseconds since the epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanResponse {
    /// Where the account stands.
    pub state: PlanState,
    /// When the plan starts (or started) on this relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<u64>,
    /// When the present state ends by itself: the trial, the paid period, or the days after a failed
    /// charge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    /// How many workspaces may be shared; absent without a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<u32>,
    /// The shared workspaces, the oldest first.
    #[serde(default)]
    pub shared: Vec<SharedWorkspace>,
    /// True when this relay takes payments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_pay: bool,
    /// The subscription, while there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<PlanSubscription>,
    /// The web page where the plan is changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// The subscription of a [`PlanResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanSubscription {
    /// How many workspaces it pays for.
    pub places: u32,
    /// How many from the next period on, when that is another number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_places: Option<u32>,
    /// The price of a period in US cents, without a tax that comes on top.
    pub amount: u32,
    /// The start of the paid period.
    pub period_start: u64,
    /// Its end: the day of the next charge, or the last day of a cancelled one.
    pub period_end: u64,
    /// It ends with the period.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
}

/// What the plan costs, and what it has (US cents a month).
pub mod price {
    /// The subscription, with [`INCLUDED`] shared workspaces.
    pub const BASE_CENTS: u32 = 2000;
    /// Every shared workspace beyond.
    pub const EXTRA_CENTS: u32 = 500;
    /// The shared workspaces the subscription starts with.
    pub const INCLUDED: u32 = 5;
}

/// The body of [`paths::PLAN_CHECKOUT`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutRequest {
    /// How many shared workspaces; without it, as many as there are, but at least [`price::INCLUDED`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<u32>,
}

/// The body of [`paths::PLAN_PLACES`]. More are charged and there at once; fewer from the next period on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacesRequest {
    /// How many shared workspaces altogether.
    pub places: u32,
    /// How many the page showed as paid for: when it is another number by now, nothing is changed.
    pub from: u32,
}

/// The body of [`paths::PLAN_SHARING`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharingRequest {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// Whether the others may be in it.
    pub on: bool,
}

/// The body of [`paths::PLAN_CANCEL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRequest {
    /// True ends the subscription with its period; false takes that back.
    pub cancel: bool,
}

/// A page to open: the answer of [`paths::PLAN_CHECKOUT`] and [`paths::PLAN_PORTAL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PageResponse {
    /// Its address.
    pub url: String,
}

/// A shared workspace of a [`PlanResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SharedWorkspace {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// Since when it is shared.
    pub since: u64,
    /// True when the others may be in its room now.
    pub sharing: bool,
    /// How many other accounts are in it.
    #[serde(default)]
    pub people: u32,
    /// The owner stopped sharing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// How a relay with a plan knows an account of a workspace: a hash over both, so that it is another one
/// in every workspace.
pub fn member_hash(workspace: &WorkspaceId, user: &UserId) -> String {
    let h = crate::hash::blake2s(&[
        b"smurg-member/1\0",
        workspace.to_string().as_bytes(),
        b"\0",
        user.as_str().as_bytes(),
    ]);
    hex::encode(&h[..16])
}

/// Response of `GET /api/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    /// The account id.
    pub user_id: UserId,
    /// The display name.
    pub name: String,
    /// The email (empty when the provider did not verify one).
    pub email: String,
}

/// Body of `POST /api/codes`: the invite link that the code stands for. Its invite must be one that
/// asks the owner (the code admits nobody by itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeCreateRequest {
    /// The whole invite link, the secret included.
    pub link: String,
}

/// Response of `POST /api/codes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeCreateResponse {
    /// The code as it is shown, `BCDF-GHJK`.
    pub code: String,
    /// The web page where people log in and type it, when the relay has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// Body of `POST /api/codes/remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRemoveRequest {
    /// The workspace.
    pub workspace_id: WorkspaceId,
}

/// Response of `GET /api/codes/<code or workspace id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeLookupResponse {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// The invite link of the code.
    pub link: String,
}

/// Body of `POST /api/identity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRequest {
    /// The workspace (the token's audience).
    pub workspace_id: WorkspaceId,
    /// The caller's machine (the token's `mk`).
    pub machine_id: MachineId,
}

/// Body of `POST /api/identity/own`: the token's `sub` is the caller's account, its audience
/// [`own_audience`] of that account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnIdentityRequest {
    /// The caller's machine (the token's `mk`).
    pub machine_id: MachineId,
}

/// Response of `POST /api/identity` and of `POST /api/identity/own`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityResponse {
    /// The identity token (an EdDSA JWT with [`IdentityClaims`]).
    pub identity_token: String,
}

/// The body of every relay error response (4xx/5xx).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpError {
    /// A stable code ([`crate::ErrorCode`] strings).
    pub error: crate::ErrorCode,
    /// A human-readable message.
    pub message: String,
}

// ---------------------------------------------------------------------------------------------------
// Tokens

/// The claims of an identity token (section 4): who logged in, for which workspace and machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityClaims {
    /// The relay's origin.
    pub iss: String,
    /// The account.
    pub sub: UserId,
    /// The display name.
    pub name: String,
    /// The email.
    pub email: String,
    /// `"smurg:<workspaceId>"` ([`identity_audience`]).
    pub aud: String,
    /// The machine id the token was asked for.
    pub mk: MachineId,
    /// Expiry, seconds since the epoch (issued + [`IDENTITY_TOKEN_TTL_SECS`]).
    pub exp: u64,
}

/// The claims of a session token (the bearer of the HTTP API and the room socket).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionClaims {
    /// The relay's origin.
    pub iss: String,
    /// The account.
    pub sub: UserId,
    /// The display name.
    pub name: String,
    /// The email.
    pub email: String,
    /// [`SESSION_AUDIENCE`].
    pub aud: String,
    /// Issued at, seconds since the epoch.
    pub iat: u64,
    /// Expiry, seconds since the epoch.
    pub exp: u64,
    /// It was made for a browser's cookie. Only such a login may spend money; a computer's is where its
    /// agents can read it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web: bool,
}

/// A JWK of an Ed25519 public key (RFC 8037).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jwk {
    /// `"OKP"`.
    pub kty: String,
    /// `"Ed25519"`.
    pub crv: String,
    /// The 32 key bytes, base64url.
    pub x: String,
    /// The key id.
    pub kid: String,
    /// `"EdDSA"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    /// `"sig"`.
    #[serde(rename = "use", default, skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
}

impl Jwk {
    /// The JWK of a verify key.
    pub fn from_verifying_key(key: &VerifyingKey, kid: impl Into<String>) -> Self {
        Jwk {
            kty: "OKP".into(),
            crv: "Ed25519".into(),
            x: b64::url_encode(key.as_bytes()),
            kid: kid.into(),
            alg: Some("EdDSA".into()),
            use_: Some("sig".into()),
        }
    }

    /// The verify key of this JWK; fails for anything but an Ed25519 OKP key.
    pub fn to_verifying_key(&self) -> Result<VerifyingKey> {
        if self.kty != "OKP" || self.crv != "Ed25519" || self.alg.as_deref().is_some_and(|a| a != "EdDSA") {
            return Err(Error::TokenInvalid("JWK is not an Ed25519 key".into()));
        }
        let x = b64::url_decode(&self.x).map_err(|_| Error::TokenInvalid("bad JWK x".into()))?;
        let x: [u8; 32] = x
            .try_into()
            .map_err(|_| Error::TokenInvalid("JWK x is not 32 bytes".into()))?;
        VerifyingKey::from_bytes(&x).map_err(|_| Error::TokenInvalid("JWK x is not a valid key".into()))
    }
}

/// `GET /.well-known/jwks.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Jwks {
    /// The keys.
    pub keys: Vec<Jwk>,
}

impl Jwks {
    /// The key with this id.
    pub fn find(&self, kid: &str) -> Option<&Jwk> {
        self.keys.iter().find(|k| k.kid == kid)
    }
}

#[derive(Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typ: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kid: Option<String>,
}

#[derive(Deserialize)]
struct StdClaims {
    exp: u64,
    aud: String,
}

/// Signs `claims` as a compact JWS (`alg: EdDSA`, `typ: JWT`, `kid`).
pub fn jwt_sign<C: Serialize>(claims: &C, key: &SigningKey, kid: &str) -> Result<String> {
    let header = JwtHeader {
        alg: "EdDSA".into(),
        typ: Some("JWT".into()),
        kid: Some(kid.into()),
    };
    let h = b64::url_encode(&serde_json::to_vec(&header).map_err(Error::encode)?);
    let p = b64::url_encode(&serde_json::to_vec(claims).map_err(Error::encode)?);
    let input = format!("{h}.{p}");
    let sig = key.sign(input.as_bytes());
    Ok(format!("{input}.{}", b64::url_encode(&sig.to_bytes())))
}

struct Parsed<'a> {
    header: JwtHeader,
    input: &'a str,
    payload: Vec<u8>,
    sig: Signature,
}

fn parse(token: &str) -> Result<Parsed<'_>> {
    let bad = |s: &str| Error::TokenInvalid(s.to_string());
    if token.len() > MAX_TOKEN_BYTES {
        return Err(bad("token too long"));
    }
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(bad("not a compact JWS"));
    };
    let header: JwtHeader = serde_json::from_slice(&b64::url_decode(h).map_err(|_| bad("bad header"))?)
        .map_err(|_| bad("bad header"))?;
    if header.alg != "EdDSA" {
        return Err(bad("alg is not EdDSA"));
    }
    let payload = b64::url_decode(p).map_err(|_| bad("bad payload"))?;
    let sig = Signature::from_slice(&b64::url_decode(s).map_err(|_| bad("bad signature"))?)
        .map_err(|_| bad("bad signature"))?;
    Ok(Parsed {
        header,
        input: &token[..h.len() + 1 + p.len()],
        payload,
        sig,
    })
}

fn finish<C: DeserializeOwned>(
    p: &Parsed<'_>,
    key: &VerifyingKey,
    audience: &str,
    now_secs: u64,
) -> Result<C> {
    key.verify_strict(p.input.as_bytes(), &p.sig)
        .map_err(|_| Error::TokenInvalid("signature does not verify".into()))?;
    let std: StdClaims =
        serde_json::from_slice(&p.payload).map_err(|e| Error::TokenInvalid(format!("claims: {e}")))?;
    if now_secs >= std.exp.saturating_add(CLOCK_LEEWAY_SECS) {
        return Err(Error::TokenExpired);
    }
    if std.aud != audience {
        return Err(Error::TokenAudience {
            expected: audience.to_string(),
            got: std.aud,
        });
    }
    serde_json::from_slice(&p.payload).map_err(|e| Error::TokenInvalid(format!("claims: {e}")))
}

/// Verifies a JWT with one key: the signature, `exp` (with [`CLOCK_LEEWAY_SECS`]) against `now_secs`,
/// and that `aud` equals `audience`; then decodes the claims. `iss` is not checked here.
pub fn jwt_verify<C: DeserializeOwned>(
    token: &str,
    key: &VerifyingKey,
    audience: &str,
    now_secs: u64,
) -> Result<C> {
    let p = parse(token)?;
    finish(&p, key, audience, now_secs)
}

/// [`jwt_verify`] with the key named by the token's `kid` in `jwks` (or the only key when the token has
/// no `kid` and the set has one key).
pub fn jwt_verify_jwks<C: DeserializeOwned>(
    token: &str,
    jwks: &Jwks,
    audience: &str,
    now_secs: u64,
) -> Result<C> {
    let p = parse(token)?;
    let jwk = match (&p.header.kid, jwks.keys.as_slice()) {
        (Some(kid), _) => jwks.find(kid),
        (None, [only]) => Some(only),
        (None, _) => None,
    }
    .ok_or_else(|| Error::TokenInvalid("no key for the token's kid".into()))?;
    finish(&p, &jwk.to_verifying_key()?, audience, now_secs)
}

/// The `kid` in a token's header, without verifying anything (to pick a key or refresh a JWKS).
pub fn jwt_kid(token: &str) -> Result<Option<String>> {
    Ok(parse(token)?.header.kid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(exp: u64, aud: &str) -> IdentityClaims {
        IdentityClaims {
            iss: "https://relay.example".into(),
            sub: UserId::new("u1").unwrap(),
            name: "Ian".into(),
            email: "ian@example.com".into(),
            aud: aud.into(),
            mk: MachineId::from_bytes([1; 16]),
            exp,
        }
    }

    #[test]
    fn control_json_shapes() {
        let hello = RelayMsg::Hello {
            you: MachineId::from_bytes([1; 16]),
            owner_user: UserId::new("u1").unwrap(),
            peers: vec![PeerPresence {
                machine: MachineId::from_bytes([2; 16]),
                user: UserId::new("u2").unwrap(),
                owner: false,
            }],
            report_members: false,
        };
        let v: serde_json::Value = serde_json::from_str(&hello.to_json().unwrap()).unwrap();
        // Only a relay with a plan says it: any other's word is what it always was.
        assert_eq!(v.get("report_members"), None);
        assert_eq!(v["t"], "hello");
        assert_eq!(v["you"], "01010101010101010101010101010101");
        assert_eq!(v["peers"][0]["owner"], false);
        assert_eq!(RelayMsg::from_json(&hello.to_json().unwrap()).unwrap(), hello);
        let online =
            r#"{"t":"peer.online","machine":"02020202020202020202020202020202","user":"u2","owner":true}"#;
        assert!(matches!(
            RelayMsg::from_json(online).unwrap(),
            RelayMsg::PeerOnline { owner: true, .. }
        ));
        assert_eq!(RelayMsg::Pong.to_json().unwrap(), r#"{"t":"pong"}"#);
        let bye = RelayMsg::Bye {
            code: BYE_REPLACED,
            reason: "replaced".into(),
        };
        assert_eq!(
            bye.to_json().unwrap(),
            r#"{"t":"bye","code":4001,"reason":"replaced"}"#
        );
        assert_eq!(MachineMsg::Ping.to_json().unwrap(), r#"{"t":"ping"}"#);
        assert_eq!(
            MachineMsg::from_json(r#"{"t":"ping"}"#).unwrap(),
            MachineMsg::Ping
        );
        assert!(MachineMsg::from_json(r#"{"t":"hello"}"#).is_err());
    }

    #[test]
    fn admission_messages() {
        let c = RelayMsg::Challenge {
            relay_key: Bytes32([0; 32]),
            nonce: Bytes32([0xff; 32]),
        };
        let j = c.to_json().unwrap();
        assert_eq!(
            j,
            format!(
                r#"{{"t":"challenge","relay_key":"{}","nonce":"{}"}}"#,
                "A".repeat(43),
                "_".repeat(42) + "8"
            )
        );
        assert_eq!(RelayMsg::from_json(&j).unwrap(), c);
        let p = MachineMsg::Prove {
            mac: Bytes32([1; 32]),
        };
        assert_eq!(MachineMsg::from_json(&p.to_json().unwrap()).unwrap(), p);
        // wrong lengths and padding are refused
        assert!(MachineMsg::from_json(r#"{"t":"prove","mac":"AAAA"}"#).is_err());
        assert!(MachineMsg::from_json(&format!(r#"{{"t":"prove","mac":"{}="}}"#, "A".repeat(43))).is_err());
        assert!(MachineMsg::from_json(r#"{"t":"prove"}"#).is_err());
    }

    /// Fixed inputs and the expected MAC, so a second implementation (or a change of this one) can be
    /// checked against it. The values were computed independently with Python's `cryptography`
    /// (X25519) and `hashlib.blake2s(…, key=…)`.
    #[test]
    fn admission_mac_vectors() {
        let machine_secret = [0x11u8; 32];
        let relay_secret = [0x22u8; 32];
        let machine_key = x25519_public_key(&machine_secret);
        let relay_key = x25519_public_key(&relay_secret);
        assert_eq!(
            hex::encode(machine_key),
            "7b4e909bbe7ffe44c465a220037d608ee35897d31ef972f07f74892cb0f73f13"
        );
        assert_eq!(
            hex::encode(relay_key),
            "0faa684ed28867b97f4a6a2dee5df8ce974e76b7018e3f22a1c4cf2678570f20"
        );
        let ws = WorkspaceId::from_random_bytes([0x33; 16]);
        let nonce = [0x44u8; 32];
        let by_machine =
            admission_mac(&machine_secret, &relay_key, &ws, &nonce, &machine_key, &relay_key).unwrap();
        let by_relay =
            admission_mac(&relay_secret, &machine_key, &ws, &nonce, &machine_key, &relay_key).unwrap();
        assert_eq!(by_machine, by_relay);
        assert_eq!(
            hex::encode(by_machine),
            "13613d9374f436705d65c72f2a7e0e044714c38f41dbcf2079397a00b37532aa"
        );
        assert!(admission_verify(
            &relay_secret,
            &machine_key,
            &ws,
            &nonce,
            &by_machine
        ));
        // every input matters
        let mut other_nonce = nonce;
        other_nonce[0] ^= 1;
        assert!(!admission_verify(
            &relay_secret,
            &machine_key,
            &ws,
            &other_nonce,
            &by_machine
        ));
        let other_ws = WorkspaceId::from_random_bytes([0x34; 16]);
        assert!(!admission_verify(
            &relay_secret,
            &machine_key,
            &other_ws,
            &nonce,
            &by_machine
        ));
        let other_key = x25519_public_key(&[0x12; 32]);
        assert!(!admission_verify(
            &relay_secret,
            &other_key,
            &ws,
            &nonce,
            &by_machine
        ));
        let mut bad = by_machine;
        bad[31] ^= 0x80;
        assert!(!admission_verify(&relay_secret, &machine_key, &ws, &nonce, &bad));
        // a MAC made without the machine's private key (with another secret) fails
        let forged = admission_mac(&[0x55; 32], &relay_key, &ws, &nonce, &machine_key, &relay_key).unwrap();
        assert!(!admission_verify(
            &relay_secret,
            &machine_key,
            &ws,
            &nonce,
            &forged
        ));
    }

    #[cfg(feature = "noise")]
    #[test]
    fn admission_key_is_the_noise_key() {
        let kp = crate::noise::StaticKeypair::from_private([0x5a; 32]).unwrap();
        assert_eq!(x25519_public_key(&kp.private), kp.public);
    }

    #[test]
    fn admission_refuses_low_order_keys() {
        let ws = WorkspaceId::from_random_bytes([0x33; 16]);
        let relay_secret = [0x22u8; 32];
        // the identity (all zero) and a point of order 8 (RFC 7748 / libsodium blacklist)
        let zero = [0u8; 32];
        let mut order8 = [0u8; 32];
        hex::decode_to_slice(
            "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
            &mut order8,
        )
        .unwrap();
        for k in [zero, order8, {
            let mut one = [0u8; 32];
            one[0] = 1;
            one
        }] {
            assert!(admission_mac(&relay_secret, &k, &ws, &[0; 32], &k, &[0; 32]).is_err());
            assert!(!admission_verify(&relay_secret, &k, &ws, &[0; 32], &[0; 32]));
        }
    }

    #[test]
    fn frames_round_trip() {
        let m = MachineId::from_bytes([7; 16]);
        let mut f = encode_frame(&m, b"payload").unwrap();
        let (id, p) = decode_frame(&f).unwrap();
        assert_eq!((id, p), (m, &b"payload"[..]));
        let src = MachineId::from_bytes([8; 16]);
        rewrite_frame(&mut f, &src).unwrap();
        assert_eq!(decode_frame(&f).unwrap().0, src);
        assert!(decode_frame(&[0; 15]).is_err());
        assert_eq!(decode_frame(&[0; 16]).unwrap().1.len(), 0);
        assert!(encode_frame(&m, &vec![0; MAX_FRAME_PAYLOAD]).is_ok());
        assert!(encode_frame(&m, &vec![0; MAX_FRAME_PAYLOAD + 1]).is_err());
        assert!(decode_frame(&vec![0; MAX_FRAME_BYTES + 1]).is_err());
    }

    #[test]
    fn http_bodies() {
        let pending: DevicePollResponse = serde_json::from_str(r#"{"pending":true}"#).unwrap();
        assert_eq!(pending, DevicePollResponse::Pending { pending: true });
        let done: DevicePollResponse = serde_json::from_str(r#"{"session_token":"x"}"#).unwrap();
        assert_eq!(
            done,
            DevicePollResponse::Done {
                session_token: "x".into()
            }
        );
        let e = HttpError {
            error: crate::ErrorCode::Conflict,
            message: "taken".into(),
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"error":"conflict","message":"taken"}"#
        );
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        assert_eq!(identity_audience(&ws), format!("smurg:{ws}"));
        assert!(ws_path(&ws, &[0; 32], Some("t")).ends_with("&token=t"));
        assert_eq!(
            ws_path(&ws, &[0xff; 32], None),
            format!("/ws/{ws}?key={}", "_".repeat(42) + "8")
        );
    }

    #[test]
    fn jwt_sign_verify() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let vk = key.verifying_key();
        let aud = "smurg:ws_x";
        let t = jwt_sign(&claims(1000, aud), &key, "k1").unwrap();
        assert_eq!(jwt_kid(&t).unwrap().as_deref(), Some("k1"));
        let c: IdentityClaims = jwt_verify(&t, &vk, aud, 900).unwrap();
        assert_eq!(c, claims(1000, aud));
        // expired (beyond the leeway)
        assert_eq!(
            jwt_verify::<IdentityClaims>(&t, &vk, aud, 1000 + CLOCK_LEEWAY_SECS),
            Err(Error::TokenExpired)
        );
        assert!(jwt_verify::<IdentityClaims>(&t, &vk, aud, 1000 + CLOCK_LEEWAY_SECS - 1).is_ok());
        // wrong audience
        assert!(matches!(
            jwt_verify::<IdentityClaims>(&t, &vk, "smurg:other", 900),
            Err(Error::TokenAudience { .. })
        ));
        // wrong key
        let other = SigningKey::from_bytes(&[4; 32]).verifying_key();
        assert!(matches!(
            jwt_verify::<IdentityClaims>(&t, &other, aud, 900),
            Err(Error::TokenInvalid(_))
        ));
        // tampered payload
        let parts: Vec<&str> = t.split('.').collect();
        let forged = b64::url_encode(&serde_json::to_vec(&claims(9999, aud)).unwrap());
        let bad = format!("{}.{}.{}", parts[0], forged, parts[2]);
        assert!(jwt_verify::<IdentityClaims>(&bad, &vk, aud, 900).is_err());
        // alg none
        let none = format!("{}.{}.", b64::url_encode(br#"{"alg":"none"}"#), parts[1]);
        assert!(jwt_verify::<IdentityClaims>(&none, &vk, aud, 900).is_err());
        assert!(jwt_verify::<IdentityClaims>("a.b", &vk, aud, 900).is_err());
    }

    #[test]
    fn jwks_verify() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let jwks = Jwks {
            keys: vec![
                Jwk::from_verifying_key(&SigningKey::from_bytes(&[9; 32]).verifying_key(), "old"),
                Jwk::from_verifying_key(&key.verifying_key(), "k1"),
            ],
        };
        let json = serde_json::to_string(&jwks).unwrap();
        assert!(json.contains(r#""use":"sig""#));
        let jwks: Jwks = serde_json::from_str(&json).unwrap();
        let t = jwt_sign(&claims(1000, "a"), &key, "k1").unwrap();
        assert!(jwt_verify_jwks::<IdentityClaims>(&t, &jwks, "a", 0).is_ok());
        let t2 = jwt_sign(&claims(1000, "a"), &key, "missing").unwrap();
        assert!(jwt_verify_jwks::<IdentityClaims>(&t2, &jwks, "a", 0).is_err());
        let mut bad = jwks.keys[1].clone();
        bad.crv = "P-256".into();
        assert!(bad.to_verifying_key().is_err());
    }
}
