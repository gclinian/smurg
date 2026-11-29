//! The relay protocol (section 5) and the relay's tokens (section 4).
//!
//! - [`RelayMsg`] / [`MachineMsg`]: the JSON control messages of the room socket (text frames), tagged
//!   by `t`.
//! - [`encode_frame`] / [`decode_frame`]: binary frames, `<16-byte machine id><payload>`.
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

// ---------------------------------------------------------------------------------------------------
// Limits

/// The most machines connected to one room.
pub const MAX_MACHINES_PER_ROOM: usize = 64;
/// The most machines of one account connected to one room.
pub const MAX_MACHINES_PER_ACCOUNT: usize = 8;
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

/// `bye` code: a newer connection with the same machine id and account replaced this one.
pub const BYE_REPLACED: u16 = 4001;
/// `bye` code: the machine id is connected under another account.
pub const BYE_MACHINE_TAKEN: u16 = 4002;
/// `bye` code: the room has [`MAX_MACHINES_PER_ROOM`] machines.
pub const BYE_ROOM_FULL: u16 = 4003;
/// `bye` code: the account has [`MAX_MACHINES_PER_ACCOUNT`] machines in the room.
pub const BYE_ACCOUNT_FULL: u16 = 4004;
/// `bye` code: a frame was larger than [`MAX_FRAME_BYTES`] or malformed.
pub const BYE_BAD_FRAME: u16 = 4005;
/// `bye` code: the token expired or is invalid.
pub const BYE_UNAUTHORIZED: u16 = 4006;
/// `bye` code: the relay is shutting the room down.
pub const BYE_GOING_AWAY: u16 = 4007;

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
    /// First message after the upgrade.
    #[serde(rename = "hello")]
    Hello {
        /// The machine id of this connection.
        you: MachineId,
        /// The account that claimed the workspace.
        owner_user: UserId,
        /// The other machines connected now.
        peers: Vec<PeerPresence>,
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
    /// `POST` (bearer): get an identity token.
    pub const IDENTITY: &str = "/api/identity";
    /// `GET`: the relay's public keys.
    pub const JWKS: &str = "/.well-known/jwks.json";
    /// `GET`: prefix of the join page (`/join/<workspace id>`).
    pub const JOIN_PREFIX: &str = "/join/";
    /// `GET`: prefix of the room socket (`/ws/<workspace id>?machine=<id>`).
    pub const WS_PREFIX: &str = "/ws/";
}

/// The room socket path and query: `/ws/<workspace_id>?machine=<machine id>` (plus `&token=…` for the
/// dev relay when `token` is given; production sends the bearer in `Authorization`).
pub fn ws_path(workspace: &WorkspaceId, machine: &MachineId, token: Option<&str>) -> String {
    match token {
        Some(t) => format!("{}{workspace}?machine={machine}&token={t}", paths::WS_PREFIX),
        None => format!("{}{workspace}?machine={machine}", paths::WS_PREFIX),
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

/// Body of `POST /api/identity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRequest {
    /// The workspace (the token's audience).
    pub workspace_id: WorkspaceId,
    /// The caller's machine (the token's `mk`).
    pub machine_id: MachineId,
}

/// Response of `POST /api/identity`.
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
        };
        let v: serde_json::Value = serde_json::from_str(&hello.to_json().unwrap()).unwrap();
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
        assert!(ws_path(&ws, &MachineId::from_bytes([0; 16]), Some("t")).ends_with("&token=t"));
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
