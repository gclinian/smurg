//! Invite links (section 4).
//!
//! `https://<relay>/join/<workspaceId>#k=<fingerprint>&s=<secret>`: `k` is
//! [`crate::roster::key_fingerprint`] of the workspace verify key, `s` the 32-byte invite
//! secret, both base64url without padding. The fragment never reaches the relay.
//!
//! - `invite_id = BLAKE2s-256("smurg-invite-id" ‖ s)[..16]` ([`derive_invite_id`])
//! - `psk = BLAKE2s-256("smurg-invite-psk" ‖ s)` ([`derive_psk`]), the Noise `XXpsk3` pre-shared key.
//!
//! Accepted link forms: `https://<host>[:port]/join/<id>#…`, `http://` only for a loopback host
//! (`localhost`, `127.0.0.1`, `[::1]`: the dev relay), and `smurg://<host>[:port]/join/<id>#…` (the link
//! scheme of the desktop app that ended with 0.10.0, meaning `https://`).

use crate::b64;
use crate::error::{Error, Result};
use crate::hash::blake2s;
use crate::ids::{InviteId, MachineId, UserId, WorkspaceId};
use crate::roster::key_fingerprint;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use std::fmt;

/// The length of an invite secret.
pub const SECRET_LEN: usize = 32;

/// `invite_id` = BLAKE2s-256("smurg-invite-id" ‖ secret)[..16].
pub fn derive_invite_id(secret: &[u8; SECRET_LEN]) -> InviteId {
    let h = blake2s(&[b"smurg-invite-id", secret]);
    let mut a = [0u8; 16];
    a.copy_from_slice(&h[..16]);
    InviteId::from_bytes(a)
}

/// `psk` = BLAKE2s-256("smurg-invite-psk" ‖ secret).
pub fn derive_psk(secret: &[u8; SECRET_LEN]) -> [u8; 32] {
    blake2s(&[b"smurg-invite-psk", secret])
}

/// A parsed (or new) invite link.
///
/// Two forms carry the same invite:
/// - the link people send: `https://<relay host>/join/<workspaceId>#k=…&s=…` ([`Invite::to_link`]; a
///   browser that opens it is sent by the relay to the hosted page, which keeps the part after `#`);
/// - the deep link `smurg://<relay host>/join/<workspaceId>#k=…&s=…` ([`Invite::to_app_link`]), which the
///   desktop app registered up to 0.10.0 (nothing opens it since; `smurg join` still reads it); `smurg://`
///   always means an `https://` relay, so a loopback dev relay (`http://`) has no deep link.
///
/// [`Invite::parse`] reads both.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    /// The relay's origin, for example `https://relay.smurg.ai` or `http://127.0.0.1:8787` (no trailing
    /// slash).
    pub relay: String,
    /// The workspace to join.
    pub workspace_id: WorkspaceId,
    /// `k`: the fingerprint of the workspace verify key.
    pub key_fingerprint: String,
    /// `s`: the invite secret.
    pub secret: [u8; SECRET_LEN],
}

impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invite")
            .field("relay", &self.relay)
            .field("workspace_id", &self.workspace_id)
            .field("key_fingerprint", &self.key_fingerprint)
            .field("secret", &"<redacted>")
            .finish()
    }
}

impl Invite {
    /// An invite for `workspace_id` at `relay` (an origin such as `https://relay.smurg.ai`), with a
    /// secret the caller drew.
    pub fn new(
        relay: &str,
        workspace_id: WorkspaceId,
        verify_key: &VerifyingKey,
        secret: [u8; SECRET_LEN],
    ) -> Result<Self> {
        let relay = normalize_origin(relay)?;
        Ok(Invite {
            relay,
            workspace_id,
            key_fingerprint: key_fingerprint(verify_key),
            secret,
        })
    }

    /// [`Invite::new`] with a secret from the operating system's RNG.
    #[cfg(feature = "rand")]
    pub fn generate(relay: &str, workspace_id: WorkspaceId, verify_key: &VerifyingKey) -> Result<Self> {
        Invite::new(relay, workspace_id, verify_key, crate::hash::random()?)
    }

    /// The link text.
    pub fn to_link(&self) -> String {
        format!(
            "{}/join/{}#k={}&s={}",
            self.relay,
            self.workspace_id,
            self.key_fingerprint,
            b64::url_encode(&self.secret)
        )
    }

    /// The deep link of the desktop app that ended with 0.10.0, `smurg://<relay host>/join/<workspaceId>#k=…&s=…`;
    /// `None` when the relay is not `https://` (a loopback dev relay).
    pub fn to_app_link(&self) -> Option<String> {
        self.relay
            .strip_prefix("https://")
            .map(|host| format!("smurg://{host}{}", &self.to_link()[self.relay.len()..]))
    }

    /// Parses a link (see the module docs for the accepted forms).
    pub fn parse(link: &str) -> Result<Self> {
        let bad = |s: &str| Error::InvalidInvite(s.to_string());
        let link = link.trim();
        let (rest, fragment) = link
            .split_once('#')
            .ok_or_else(|| bad("the link has no #k=…&s=… part"))?;
        let (origin, path) = split_origin(rest)?;
        let id = path
            .strip_prefix("/join/")
            .ok_or_else(|| bad("the path is not /join/<workspace id>"))?
            .trim_end_matches('/');
        let workspace_id: WorkspaceId = id.parse().map_err(|_| bad("bad workspace id"))?;
        let mut k = None;
        let mut s = None;
        for pair in fragment.split('&') {
            match pair.split_once('=') {
                Some(("k", v)) if k.is_none() => k = Some(v),
                Some(("s", v)) if s.is_none() => s = Some(v),
                Some(("k" | "s", _)) => return Err(bad("repeated k or s")),
                _ => {}
            }
        }
        let k = k.ok_or_else(|| bad("missing k"))?;
        let fp = b64::url_decode(k).map_err(|_| bad("bad k"))?;
        if fp.len() != 32 {
            return Err(bad("k is not 32 bytes"));
        }
        let secret = b64::url_decode(s.ok_or_else(|| bad("missing s"))?).map_err(|_| bad("bad s"))?;
        let secret: [u8; SECRET_LEN] = secret.try_into().map_err(|_| bad("s is not 32 bytes"))?;
        Ok(Invite {
            relay: origin,
            workspace_id,
            key_fingerprint: k.to_string(),
            secret,
        })
    }

    /// The invite id the owner's daemon keeps the invite under.
    pub fn invite_id(&self) -> InviteId {
        derive_invite_id(&self.secret)
    }

    /// The Noise `XXpsk3` pre-shared key.
    pub fn psk(&self) -> [u8; 32] {
        derive_psk(&self.secret)
    }

    /// True when `key` is the workspace verify key this link names (the joiner's pin check).
    pub fn matches_key(&self, key: &VerifyingKey) -> bool {
        // Both sides are public values; a plain comparison is fine.
        key_fingerprint(key) == self.key_fingerprint
    }
}

/// What the owner's daemon stores per invite (`invites.json`). Never contains the secret itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteRecord {
    /// [`derive_invite_id`].
    pub invite_id: InviteId,
    /// [`derive_psk`], base64url.
    #[serde(with = "psk_b64")]
    pub psk: [u8; 32],
    /// ms since the epoch.
    pub created_at: u64,
    /// ms since the epoch.
    pub expires_at: u64,
    /// Joins left; a join of an account that is already a member does not use one.
    pub uses_left: u32,
    /// The machines this invite brought into the roster (a new member's machine, or a machine the
    /// owner allowed), at most [`MAX_INVITE_USED_BY`]. Such a machine may run the join again with
    /// the same invite after it is used up, to get the roster it never received (its answer was
    /// lost); that never spends a use and is refused to every other machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<MachineId>,
    /// The invite of the workspace's code: it never expires or runs out, and a new member waits for the
    /// owner's approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The web page where the code is typed, as the relay named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// The accounts the owner refused at this code's invite: they are not asked about again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied: Vec<UserId>,
}

/// The `expires_at` of the invite of a workspace's code: the end of the year 9999.
pub const CODE_EXPIRES_AT: u64 = 253_402_300_799_000;

/// The most machines an [`InviteRecord`] remembers in `used_by` (the oldest dropped first).
pub const MAX_INVITE_USED_BY: usize = 128;

impl InviteRecord {
    /// The record of a new invite.
    pub fn new(invite: &Invite, created_at: u64, expires_at: u64, uses: u32) -> Self {
        InviteRecord {
            invite_id: invite.invite_id(),
            psk: invite.psk(),
            created_at,
            expires_at,
            uses_left: uses,
            used_by: Vec::new(),
            code: None,
            page: None,
            denied: Vec::new(),
        }
    }

    /// The record of the invite behind a workspace's code.
    pub fn of_code(invite: &Invite, created_at: u64, code: String, page: Option<String>) -> Self {
        InviteRecord {
            code: Some(code),
            page,
            ..InviteRecord::new(invite, created_at, CODE_EXPIRES_AT, 1)
        }
    }

    /// True when a new member waits for the owner's approval.
    pub fn asks(&self) -> bool {
        self.code.is_some()
    }

    /// Remembers that the owner refused `user` at this invite.
    pub fn note_denied(&mut self, user: &UserId) {
        if !self.denied.contains(user) {
            self.denied.push(user.clone());
        }
        while self.denied.len() > MAX_INVITE_USED_BY {
            self.denied.remove(0);
        }
    }

    /// True when the invite can still admit a new member at `now` (ms).
    pub fn usable(&self, now: u64) -> bool {
        now < self.expires_at && self.uses_left > 0
    }

    /// True when `machine` may run a join with this invite at `now` (ms): the invite is usable, or
    /// it has not expired and brought `machine` in before (a retry after a lost answer).
    pub fn usable_by(&self, now: u64, machine: &MachineId) -> bool {
        self.usable(now) || (self.unexpired(now) && self.used_by.contains(machine))
    }

    /// Remembers that the invite brought `machine` into the roster.
    pub fn note_used_by(&mut self, machine: MachineId) {
        if !self.used_by.contains(&machine) {
            self.used_by.push(machine);
        }
        while self.used_by.len() > MAX_INVITE_USED_BY {
            self.used_by.remove(0);
        }
    }

    /// True when the invite has not expired at `now` (ms); enough for a member adding another machine.
    pub fn unexpired(&self, now: u64) -> bool {
        now < self.expires_at
    }
}

mod psk_b64 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::b64::url_encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        let v = crate::b64::url_decode(&s).map_err(serde::de::Error::custom)?;
        v.try_into()
            .map_err(|_| serde::de::Error::custom("psk is not 32 bytes"))
    }
}

fn is_loopback(host: &str) -> bool {
    let h = host.rsplit_once(':').map_or(host, |(h, p)| {
        if p.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            host
        }
    });
    matches!(h, "localhost" | "127.0.0.1" | "[::1]")
}

fn check_host(host: &str) -> Result<()> {
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
        && !host.starts_with(':');
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidInvite(format!("bad relay host {host:?}")))
    }
}

/// Splits `scheme://host[:port]/path` into the normalized origin and the path.
fn split_origin(s: &str) -> Result<(String, &str)> {
    let (scheme, rest) = s
        .split_once("://")
        .ok_or_else(|| Error::InvalidInvite("the link has no scheme".into()))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    check_host(host)?;
    let host = host.to_ascii_lowercase();
    let origin = match scheme.to_ascii_lowercase().as_str() {
        "https" | "smurg" => format!("https://{host}"),
        "http" if is_loopback(&host) => format!("http://{host}"),
        _ => {
            return Err(Error::InvalidInvite(
                "the relay must be https (http only for loopback)".into(),
            ));
        }
    };
    Ok((origin, path))
}

fn normalize_origin(relay: &str) -> Result<String> {
    let (origin, path) = split_origin(relay.trim().trim_end_matches('/'))?;
    if !path.is_empty() {
        return Err(Error::InvalidInvite(
            "the relay must be an origin without a path".into(),
        ));
    }
    Ok(origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn vk() -> VerifyingKey {
        SigningKey::from_bytes(&[4; 32]).verifying_key()
    }

    #[test]
    fn round_trip() {
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        let inv = Invite::new("https://relay.smurg.ai/", ws, &vk(), [9; 32]).unwrap();
        let link = inv.to_link();
        assert!(link.starts_with(&format!("https://relay.smurg.ai/join/{ws}#k=")));
        let back = Invite::parse(&link).unwrap();
        assert_eq!(back, inv);
        assert!(back.matches_key(&vk()));
        assert!(!back.matches_key(&SigningKey::from_bytes(&[5; 32]).verifying_key()));
        let app = link.replacen("https://", "smurg://", 1);
        assert_eq!(Invite::parse(&app).unwrap(), inv);
        assert_eq!(inv.to_app_link().as_deref(), Some(app.as_str()));
        let dev = Invite::new("http://127.0.0.1:8787", ws, &vk(), [9; 32]).unwrap();
        assert_eq!(dev.to_app_link(), None);
    }

    #[test]
    fn derivations() {
        let s = [9u8; 32];
        let id = derive_invite_id(&s);
        assert_eq!(&id.as_bytes()[..], &blake2s(&[b"smurg-invite-id", &s])[..16]);
        assert_eq!(derive_psk(&s), blake2s(&[b"smurg-invite-psk", &s]));
        assert_ne!(&derive_psk(&s)[..16], &id.as_bytes()[..]);
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        let inv = Invite::new("https://r.example", ws, &vk(), s).unwrap();
        assert_eq!(inv.invite_id(), id);
        let rec = InviteRecord::new(&inv, 0, 100, 1);
        assert!(rec.usable(99) && !rec.usable(100));
        let json = serde_json::to_string(&rec).unwrap();
        assert_eq!(serde_json::from_str::<InviteRecord>(&json).unwrap(), rec);
    }

    #[test]
    fn rejects_bad_links() {
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        let good = Invite::new("http://127.0.0.1:8787", ws, &vk(), [9; 32])
            .unwrap()
            .to_link();
        assert!(Invite::parse(&good).is_ok());
        assert!(Invite::parse(&good.replace("127.0.0.1", "evil.example")).is_err());
        assert!(Invite::parse(&good.replace("#k=", "#x=")).is_err());
        assert!(Invite::parse(&good.replace("/join/", "/joinx/")).is_err());
        assert!(Invite::parse(good.split('#').next().unwrap()).is_err());
        assert!(Invite::parse(&format!("{good}&s=AAAA")).is_err());
        assert!(Invite::parse("ftp://x/join/ws_AAAAAAAAAAAAAAAAAAAAAA#k=a&s=b").is_err());
        assert!(Invite::new("https://r.example/path", ws, &vk(), [0; 32]).is_err());
        assert!(!format!("{:?}", Invite::parse(&good).unwrap()).contains("CQkJ"));
    }
}
