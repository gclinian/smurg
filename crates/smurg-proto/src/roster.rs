//! The roster: the signed list of a workspace's members and machines (section 4).
//!
//! The owner's daemon builds a [`Roster`], signs it with the workspace key ([`SignedRoster::sign`]) and
//! every daemon accepts it only when [`SignedRoster::verify`] succeeds against the verify key it pinned at
//! join and [`accepts`] says the version is not lower than the one it holds.
//!
//! Canonical bytes: the roster with members sorted by `user_id` and machines sorted by `machine_id`,
//! encoded as MessagePack with named fields (`rmp_serde::to_vec_named`). The signature is Ed25519 over
//! `"smurg-roster/1" ‖ bytes`. A verifier also checks that the bytes are canonical (decode, re-encode,
//! compare), so one roster has exactly one signed form.

use crate::b64;
use crate::error::{Error, Result};
use crate::hash::blake2s;
use crate::ids::{MachineId, UserId, WorkspaceId};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The domain prefix of roster signatures.
pub const ROSTER_DOMAIN: &[u8] = b"smurg-roster/1";

/// The most members a roster may list.
pub const MAX_MEMBERS: usize = 256;

/// The most machines a roster may list (the relay's room cap is 64; this is a sanity bound).
pub const MAX_MACHINES: usize = 1024;

/// A member's role in the workspace. Only the owner holds the workspace key; the role grants nothing
/// on any machine (section 3 rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    /// The member whose machine created the workspace and holds the workspace key.
    Owner,
    /// Everyone else.
    Member,
}

/// A person in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Member {
    /// The relay account.
    pub user_id: UserId,
    /// The display name (from the identity token). Used in `@name` addresses.
    pub name: String,
    /// The account's email.
    pub email: String,
    /// Owner or member.
    pub role: MemberRole,
}

/// A computer of a member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Machine {
    /// `MachineId::from_noise_key(noise_key)`; checked by [`Roster::validate`].
    pub machine_id: MachineId,
    /// The member this machine belongs to.
    pub user_id: UserId,
    /// The machine's name (unique in the roster), used in agent addresses `<machine>/<session>`.
    pub name: String,
    /// The machine's X25519 Noise static public key.
    #[serde(with = "serde_bytes")]
    #[cfg_attr(feature = "ts", ts(type = "Array<number>"))]
    pub noise_key: [u8; 32],
    /// When the machine joined (ms since the epoch).
    pub added_at: u64,
}

/// The name a browser joins with: `browser-` and the first 8 hex digits of its machine id. The name is
/// the mark: a field of its own in [`Machine`] would make every older smurg refuse the roster (its bytes
/// must be exactly what the reader encodes again).
pub fn browser_name(id: &MachineId) -> String {
    let id = id.to_string();
    format!("browser-{}", id.get(..8).unwrap_or(&id))
}

impl Machine {
    /// True for a browser that runs the web app (it has no agents, folders or terminals).
    pub fn is_browser(&self) -> bool {
        self.name == browser_name(&self.machine_id)
    }
}

/// The list of members and machines of a workspace, at one version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Roster {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// Increases by one with every change the owner signs.
    pub version: u64,
    /// When it was signed (ms since the epoch).
    pub issued_at: u64,
    /// The workspace's display name.
    pub name: String,
    /// The members.
    pub members: Vec<Member>,
    /// The machines.
    pub machines: Vec<Machine>,
    /// Machine keys the owner removed (`machine.remove`, `member.remove`): a join with one of these keys
    /// is refused until the owner forgives it (`machine.forgive`). At most [`MAX_REMOVED_KEYS`], the
    /// oldest dropped first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_keys: Vec<RemovedKey>,
}

/// The most removed machine keys a roster remembers.
pub const MAX_REMOVED_KEYS: usize = 256;

/// A machine key the owner removed from the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RemovedKey {
    /// `MachineId::from_noise_key(noise_key)`.
    pub machine_id: MachineId,
    /// The account the machine belonged to.
    pub user_id: UserId,
    /// The machine's name when it was removed.
    pub name: String,
    /// When it was removed (ms since the epoch).
    pub removed_at: u64,
    /// The name of the machine's member when it was removed (at most 200 characters), so that a
    /// person can recognise the machine after the member is gone too.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub member_name: String,
    /// The email of the machine's member when it was removed (at most 254 characters).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
}

/// The first `max` characters of `s`.
fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl Roster {
    /// A first roster (version 1) with the owner and the owner's machine.
    pub fn new_workspace(
        workspace_id: WorkspaceId,
        name: impl Into<String>,
        owner: Member,
        owner_machine: Machine,
        issued_at: u64,
    ) -> Self {
        Roster {
            workspace_id,
            version: 1,
            issued_at,
            name: name.into(),
            members: vec![Member {
                role: MemberRole::Owner,
                ..owner
            }],
            machines: vec![owner_machine],
            removed_keys: Vec::new(),
        }
    }

    /// True when the owner removed the machine with this id and has not forgiven it.
    pub fn is_removed(&self, id: &MachineId) -> bool {
        self.removed_keys.iter().any(|k| &k.machine_id == id)
    }

    /// Remembers a removed machine (the oldest is dropped beyond [`MAX_REMOVED_KEYS`]). The member's
    /// name and email are taken from this roster, so call it before the member is dropped.
    pub fn remember_removed(&mut self, m: &Machine, at: u64) {
        let (member_name, email) = self
            .member(&m.user_id)
            .map(|u| (clip(&u.name, 200), clip(&u.email, 254)))
            .unwrap_or_default();
        self.removed_keys.retain(|k| k.machine_id != m.machine_id);
        self.removed_keys.push(RemovedKey {
            machine_id: m.machine_id,
            user_id: m.user_id.clone(),
            name: clip(&m.name, 200),
            removed_at: at,
            member_name,
            email,
        });
        while self.removed_keys.len() > MAX_REMOVED_KEYS {
            self.removed_keys.remove(0);
        }
    }

    /// The member with this account, if listed.
    pub fn member(&self, user: &UserId) -> Option<&Member> {
        self.members.iter().find(|m| &m.user_id == user)
    }

    /// The machine with this id, if listed.
    pub fn machine(&self, id: &MachineId) -> Option<&Machine> {
        self.machines.iter().find(|m| &m.machine_id == id)
    }

    /// The machine whose Noise static key is `key`, if listed. This is the check after every handshake
    /// (section 6): a key that is not in the roster gets no channel.
    pub fn machine_by_key(&self, key: &[u8; 32]) -> Option<&Machine> {
        let id = MachineId::from_noise_key(key);
        self.machines
            .iter()
            .find(|m| m.machine_id == id && &m.noise_key == key)
    }

    /// The machine with this name, if listed.
    pub fn machine_by_name(&self, name: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.name == name)
    }

    /// The members whose name is `name` (names are not unique across accounts).
    pub fn members_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Member> + 'a {
        self.members.iter().filter(move |m| m.name == name)
    }

    /// The machines of one member.
    pub fn machines_of<'a>(&'a self, user: &'a UserId) -> impl Iterator<Item = &'a Machine> + 'a {
        self.machines.iter().filter(move |m| &m.user_id == user)
    }

    /// The owner (the first member with the `owner` role).
    pub fn owner(&self) -> Option<&Member> {
        self.members.iter().find(|m| m.role == MemberRole::Owner)
    }

    /// Checks the structural rules: exactly one owner, unique member ids, unique machine ids and names,
    /// every machine belongs to a listed member, every machine id matches its key, and the size bounds.
    pub fn validate(&self) -> Result<()> {
        let bad = |s: &str| Err(Error::InvalidRoster(s.to_string()));
        if self.members.len() > MAX_MEMBERS
            || self.machines.len() > MAX_MACHINES
            || self.removed_keys.len() > MAX_REMOVED_KEYS
        {
            return bad("too many members or machines");
        }
        if self
            .members
            .iter()
            .filter(|m| m.role == MemberRole::Owner)
            .count()
            != 1
        {
            return bad("a roster has exactly one owner");
        }
        let mut users = HashSet::new();
        for m in &self.members {
            if !users.insert(&m.user_id) {
                return bad("duplicate member");
            }
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for m in &self.machines {
            if !ids.insert(m.machine_id) || !names.insert(m.name.as_str()) {
                return bad("duplicate machine id or name");
            }
            if MachineId::from_noise_key(&m.noise_key) != m.machine_id {
                return bad("machine id does not match its key");
            }
            if !users.contains(&m.user_id) {
                return bad("machine of a user who is not a member");
            }
        }
        Ok(())
    }

    /// The canonical MessagePack bytes (sorted members and machines, named fields).
    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        let mut r = self.clone();
        r.members.sort_by(|a, b| a.user_id.cmp(&b.user_id));
        r.machines.sort_by_key(|m| m.machine_id);
        r.removed_keys.sort_by_key(|k| k.machine_id);
        rmp_serde::to_vec_named(&r).map_err(Error::encode)
    }
}

/// A roster as signed by the workspace key: the canonical bytes and the Ed25519 signature over
/// `"smurg-roster/1" ‖ bytes`. Stored as `roster.bin` ([`SignedRoster::to_bytes`]) and carried in the peer
/// hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedRoster {
    /// [`Roster::canonical_bytes`].
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
    /// 64-byte Ed25519 signature.
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl SignedRoster {
    /// Validates and signs a roster.
    pub fn sign(roster: &Roster, key: &SigningKey) -> Result<Self> {
        roster.validate()?;
        let bytes = roster.canonical_bytes()?;
        let signature = key.sign(&signed_message(&bytes)).to_bytes().to_vec();
        Ok(SignedRoster { bytes, signature })
    }

    /// Verifies the signature against the pinned workspace verify key, decodes the roster, checks that
    /// the bytes are canonical and that the roster passes [`Roster::validate`]. Fails closed.
    pub fn verify(&self, key: &VerifyingKey) -> Result<Roster> {
        let sig = Signature::from_slice(&self.signature)
            .map_err(|_| Error::BadSignature("roster signature is not 64 bytes".into()))?;
        key.verify_strict(&signed_message(&self.bytes), &sig)
            .map_err(|_| Error::BadSignature("roster signature does not verify".into()))?;
        let roster: Roster = rmp_serde::from_slice(&self.bytes).map_err(Error::decode)?;
        if roster.canonical_bytes()? != self.bytes {
            return Err(Error::InvalidRoster("roster bytes are not canonical".into()));
        }
        roster.validate()?;
        Ok(roster)
    }

    /// [`SignedRoster::verify`], then also requires the roster to be for `workspace`.
    pub fn verify_for(&self, key: &VerifyingKey, workspace: &WorkspaceId) -> Result<Roster> {
        let r = self.verify(key)?;
        if &r.workspace_id != workspace {
            return Err(Error::StaleRoster("roster is for another workspace".into()));
        }
        Ok(r)
    }

    /// MessagePack of this signed roster (the `roster.bin` file).
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec_named(self).map_err(Error::encode)
    }

    /// Parses [`SignedRoster::to_bytes`]. Does not verify.
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        rmp_serde::from_slice(b).map_err(Error::decode)
    }
}

fn signed_message(bytes: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(ROSTER_DOMAIN.len() + bytes.len());
    m.extend_from_slice(ROSTER_DOMAIN);
    m.extend_from_slice(bytes);
    m
}

/// The version rule of section 4: a verified roster `new` replaces `current` only when it is for the
/// same workspace and its version is not lower. With no current roster any verified roster is accepted.
pub fn accepts(current: Option<&Roster>, new: &Roster) -> bool {
    match current {
        None => true,
        Some(c) => c.workspace_id == new.workspace_id && new.version >= c.version,
    }
}

/// The fingerprint of a workspace verify key: base64url (no padding) of BLAKE2s-256 of the 32 key
/// bytes; 43 characters. It is the `k` of an invite link.
pub fn key_fingerprint(key: &VerifyingKey) -> String {
    b64::url_encode(&blake2s(&[key.as_bytes()]))
}

/// Makes a new workspace signing key.
#[cfg(feature = "rand")]
pub fn generate_signing_key() -> Result<SigningKey> {
    Ok(SigningKey::from_bytes(&crate::hash::random()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn machine(user: &str, name: &str, seed: u8) -> Machine {
        let noise_key = [seed; 32];
        Machine {
            machine_id: MachineId::from_noise_key(&noise_key),
            user_id: UserId::new(user).unwrap(),
            name: name.into(),
            noise_key,
            added_at: 1,
        }
    }

    pub(crate) fn sample() -> Roster {
        let owner = Member {
            user_id: UserId::new("u1").unwrap(),
            name: "Ian".into(),
            email: "ian@example.com".into(),
            role: MemberRole::Owner,
        };
        let mut r = Roster::new_workspace(
            WorkspaceId::from_random_bytes([1; 16]),
            "team",
            owner,
            machine("u1", "ian-laptop", 1),
            1000,
        );
        r.members.push(Member {
            user_id: UserId::new("u2").unwrap(),
            name: "Ann".into(),
            email: "ann@example.com".into(),
            role: MemberRole::Member,
        });
        r.machines.push(machine("u2", "ann-pc", 2));
        r
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn sign_and_verify() {
        let r = sample();
        let s = SignedRoster::sign(&r, &key(5)).unwrap();
        let v = s.verify(&key(5).verifying_key()).unwrap();
        assert_eq!(v.canonical_bytes().unwrap(), r.canonical_bytes().unwrap());
        assert_eq!(v.version, 1);
        assert!(s.verify_for(&key(5).verifying_key(), &r.workspace_id).is_ok());
        assert!(
            s.verify_for(&key(5).verifying_key(), &WorkspaceId::from_random_bytes([2; 16]))
                .is_err()
        );
        let file = SignedRoster::from_bytes(&s.to_bytes().unwrap()).unwrap();
        assert_eq!(file, s);
    }

    #[test]
    fn order_does_not_change_the_bytes() {
        let r = sample();
        let mut r2 = r.clone();
        r2.members.reverse();
        r2.machines.reverse();
        assert_eq!(r.canonical_bytes().unwrap(), r2.canonical_bytes().unwrap());
    }

    #[test]
    fn tamper_and_wrong_key_fail() {
        let s = SignedRoster::sign(&sample(), &key(5)).unwrap();
        assert!(matches!(
            s.verify(&key(6).verifying_key()),
            Err(Error::BadSignature(_))
        ));
        let mut t = s.clone();
        let last = t.bytes.len() - 1;
        t.bytes[last] ^= 1;
        assert!(t.verify(&key(5).verifying_key()).is_err());
        let mut t = s.clone();
        t.signature[0] ^= 1;
        assert!(t.verify(&key(5).verifying_key()).is_err());
        let mut t = s;
        t.signature.pop();
        assert!(t.verify(&key(5).verifying_key()).is_err());
    }

    #[test]
    fn non_canonical_bytes_fail() {
        let mut r = sample();
        r.members.reverse();
        let bytes = rmp_serde::to_vec_named(&r).unwrap();
        let k = key(5);
        let signature = k.sign(&signed_message(&bytes)).to_bytes().to_vec();
        let s = SignedRoster { bytes, signature };
        assert!(matches!(
            s.verify(&k.verifying_key()),
            Err(Error::InvalidRoster(_))
        ));
    }

    #[test]
    fn validation_rules() {
        let mut r = sample();
        r.machines.push(machine("u3", "ghost", 3));
        assert!(r.validate().is_err());
        let mut r = sample();
        r.machines[1].noise_key = [9; 32];
        assert!(r.validate().is_err());
        let mut r = sample();
        r.members[1].role = MemberRole::Owner;
        assert!(r.validate().is_err());
        let mut r = sample();
        r.machines[1].name = "ian-laptop".into();
        assert!(r.validate().is_err());
        assert!(SignedRoster::sign(&r, &key(5)).is_err());
    }

    #[test]
    fn removed_keys_are_signed_and_bounded() {
        let mut r = sample();
        let old = r.canonical_bytes().unwrap();
        let m = r.machines[1].clone();
        r.remember_removed(&m, 5);
        r.remember_removed(&m, 6);
        assert_eq!(r.removed_keys.len(), 1);
        assert!(r.is_removed(&m.machine_id));
        assert_eq!(r.removed_keys[0].member_name, "Ann");
        assert_eq!(r.removed_keys[0].email, "ann@example.com");
        assert_eq!(r.removed_keys[0].name, "ann-pc");
        let s = SignedRoster::sign(&r, &key(5)).unwrap();
        assert!(
            s.verify(&key(5).verifying_key())
                .unwrap()
                .is_removed(&m.machine_id)
        );
        // a roster without removed keys keeps its old bytes
        assert_eq!(sample().canonical_bytes().unwrap(), old);
        for i in 0..(MAX_REMOVED_KEYS as u32 + 3) {
            let mut x = machine("u2", "x", 1);
            x.machine_id = MachineId::from_noise_key(&[
                i as u8,
                (i >> 8) as u8,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
                7,
            ]);
            r.remember_removed(&x, 7);
        }
        assert_eq!(r.removed_keys.len(), MAX_REMOVED_KEYS);
    }

    #[test]
    fn version_rule() {
        let r1 = sample();
        let mut r2 = r1.clone();
        r2.version = 2;
        assert!(accepts(None, &r1));
        assert!(accepts(Some(&r1), &r2));
        assert!(accepts(Some(&r2), &r2));
        assert!(!accepts(Some(&r2), &r1));
        let mut other = r2.clone();
        other.workspace_id = WorkspaceId::from_random_bytes([3; 16]);
        assert!(!accepts(Some(&r1), &other));
    }

    #[test]
    fn lookups_and_fingerprint() {
        let r = sample();
        assert_eq!(r.machine_by_key(&[2; 32]).unwrap().name, "ann-pc");
        assert!(r.machine_by_key(&[3; 32]).is_none());
        assert_eq!(r.owner().unwrap().name, "Ian");
        assert_eq!(r.machines_of(&UserId::new("u2").unwrap()).count(), 1);
        let fp = key_fingerprint(&key(5).verifying_key());
        assert_eq!(fp.len(), 43);
        assert_ne!(fp, key_fingerprint(&key(6).verifying_key()));
    }
}
