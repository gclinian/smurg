//! Invites, joins and removals (section 4).
//!
//! - `invite.create|list|revoke` on the owner's machine; `invites.json` keeps `{invite_id, psk,
//!   created_at, expires_at, uses_left}`, never the secret.
//! - The owner's side of a join: the joiner's first frame names the invite id, so the owner picks the
//!   psk before the `XXpsk3` handshake (an unknown or expired invite gets a random psk: the handshake
//!   then fails exactly like a wrong one). Inside the channel the `JoinRequest`'s identity token is
//!   verified against the relay's JWKS (signature, issuer, audience, expiry, `mk` = the handshake key's
//!   machine id), then roster version+1 is signed. Every refusal is the same answer.
//! - The joiner's side (`join`): an identity token, the room, an owner machine (`owner: true`), the
//!   handshake with the invite's psk, and the checks of `JoinAccepted` (the key fingerprint against the
//!   link, the roster against that key, this machine and the owner's machine in it) before the key is
//!   pinned.
//! - `member.remove` and `machine.remove`: a roster without them; every machine drops their channels.

use crate::error::{ApiError, ApiResult};
use crate::net;
use crate::state::{WorkspaceMeta, Ws, WsFiles, json_bytes};
use crate::{Daemon, Save, util};
use futures_util::{SinkExt, StreamExt};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{InviteId, MachineId, UserId, WorkspaceId};
use smurg_proto::invite::{Invite, InviteRecord};
use smurg_proto::local::{
    InviteCreateParams, InviteCreateResult, InviteListResult, InviteView, JoinParams, MembersResult,
    WorkspaceResult,
};
use smurg_proto::noise::{Handshake, Side};
use smurg_proto::peer::{JoinAccepted, JoinRequest, PeerMsg, Wire};
use smurg_proto::relay::{IdentityClaims, RelayMsg, decode_frame, encode_frame, identity_audience, ws_path};
use smurg_proto::roster::{Machine, Member, MemberRole, Roster, SignedRoster};
use smurg_proto::types::{validate_member_name, validate_name};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

/// The one answer to every refused join: it does not say which check failed.
pub(crate) const REFUSED: &str = "the invite was refused";

/// The most invites kept per workspace.
const MAX_INVITES: usize = 100;

impl Daemon {
    fn owned_ws<'a>(&self, st: &'a mut crate::State, ws: &WorkspaceId) -> ApiResult<&'a mut Ws> {
        let w = st
            .workspaces
            .get_mut(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        if w.key.is_none() {
            return Err(ApiError::forbidden(
                "only the owner's machine (the one that created the workspace) can do this",
            ));
        }
        Ok(w)
    }

    /// `invite.create`.
    pub(crate) fn invite_create(
        &self,
        ws: WorkspaceId,
        p: InviteCreateParams,
    ) -> ApiResult<InviteCreateResult> {
        let (c, _) = self.credentials()?;
        let uses = p.uses.unwrap_or(1);
        let days = p.days.unwrap_or(7);
        if !(1..=100).contains(&uses) || !(1..=90).contains(&days) {
            return Err(ApiError::bad("--uses is 1 to 100 and --days is 1 to 90"));
        }
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let now = util::now_ms();
        w.invites.retain(|i| i.unexpired(now));
        if w.invites.len() >= MAX_INVITES {
            return Err(ApiError::conflict("too many open invites: revoke some first"));
        }
        let invite = Invite::generate(&c.account.relay, ws, &w.verify_key)?;
        let expires_at = now + u64::from(days) * 24 * 3600 * 1000;
        w.invites.push(InviteRecord::new(&invite, now, expires_at, uses));
        self.save(w, Save::Invites);
        Ok(InviteCreateResult {
            link: invite.to_link(),
            app_link: invite.to_app_link(),
            invite_id: invite.invite_id(),
            expires_at,
            uses,
        })
    }

    /// `invite.list`.
    pub(crate) fn invite_list(&self, ws: WorkspaceId) -> ApiResult<InviteListResult> {
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let now = util::now_ms();
        let mut invites: Vec<InviteView> = w
            .invites
            .iter()
            .map(|i| InviteView {
                invite_id: i.invite_id,
                created_at: i.created_at,
                expires_at: i.expires_at,
                uses_left: i.uses_left,
                spent: !i.usable(now),
            })
            .collect();
        invites.sort_by_key(|i| std::cmp::Reverse(i.created_at));
        Ok(InviteListResult { invites })
    }

    /// `invite.revoke`.
    pub(crate) fn invite_revoke(&self, ws: WorkspaceId, id: InviteId) -> ApiResult<()> {
        let mut st = self.state();
        let w = self.owned_ws(&mut st, &ws)?;
        let before = w.invites.len();
        w.invites.retain(|i| i.invite_id != id);
        if w.invites.len() == before {
            return Err(ApiError::not_found(format!("no invite {id}")));
        }
        self.save(w, Save::Invites);
        Ok(())
    }

    /// The psk for a joiner's handshake: the invite's when it is known and not expired, otherwise a
    /// random one (so the handshake fails the same way as with a wrong psk).
    pub(crate) fn join_psk(&self, ws: &WorkspaceId, id: &InviteId) -> [u8; 32] {
        let now = util::now_ms();
        let found = self.state().workspaces.get(ws).and_then(|w| {
            w.key.as_ref()?;
            w.invites
                .iter()
                .find(|i| &i.invite_id == id && i.unexpired(now))
                .map(|i| i.psk)
        });
        found.unwrap_or_else(|| {
            let mut b = [0u8; 32];
            if getrandom::fill(&mut b).is_err() {
                // Without randomness no psk can match a real invite either: a fixed value that no
                // derivation produces in practice still fails the handshake.
                b = [0x5a; 32];
            }
            b
        })
    }

    /// The owner's side of a join, after the `XXpsk3` handshake with the psk of `invite`.
    pub(crate) async fn accept_join(
        &self,
        ws: &WorkspaceId,
        key: &[u8; 32],
        invite: &InviteId,
        req: JoinRequest,
    ) -> Result<JoinAccepted, ()> {
        match self.check_join(ws, key, invite, req).await {
            Ok(a) => Ok(a),
            Err(e) => {
                eprintln!("smurg daemon: refused a join to {ws}: {e}");
                Err(())
            }
        }
    }

    async fn check_join(
        &self,
        ws: &WorkspaceId,
        key: &[u8; 32],
        invite: &InviteId,
        req: JoinRequest,
    ) -> ApiResult<JoinAccepted> {
        if &req.invite_id != invite {
            return Err(ApiError::bad(
                "the request names another invite than the handshake",
            ));
        }
        let (_, o) = self.credentials()?;
        let claims: IdentityClaims = self
            .verify_relay_token(&o, &req.identity_token, &identity_audience(ws))
            .await?;
        if claims.iss != o.origin {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token's issuer is not this relay",
            ));
        }
        let machine_id = MachineId::from_noise_key(key);
        if claims.mk != machine_id {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token is for another machine",
            ));
        }
        let now = util::now_ms();
        let signed = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, ws)?;
            let Some(idx) = w
                .invites
                .iter()
                .position(|i| &i.invite_id == invite && i.unexpired(now))
            else {
                return Err(ApiError::new(
                    ErrorCode::InvalidInvite,
                    "unknown or expired invite",
                ));
            };
            let is_member = w.roster.member(&claims.sub).is_some();
            if let Some(m) = w.roster.machine(&machine_id) {
                if m.user_id == claims.sub && m.noise_key == *key {
                    // A retry after a lost answer: the same roster again, no use taken.
                    return Ok(JoinAccepted {
                        verify_key: w.verify_key.to_bytes(),
                        roster: w.signed.clone(),
                    });
                }
                return Err(ApiError::conflict(
                    "the machine is in the roster under another account",
                ));
            }
            if !is_member && w.invites[idx].uses_left == 0 {
                return Err(ApiError::new(ErrorCode::InvalidInvite, "the invite is used up"));
            }
            let mut r: Roster = w.roster.clone();
            if !is_member {
                let name = if validate_member_name(&claims.name).is_ok() {
                    claims.name.clone()
                } else {
                    util::sanitize_name(claims.email.split('@').next().unwrap_or(""), "member")
                };
                r.members.push(Member {
                    user_id: claims.sub.clone(),
                    name,
                    email: claims.email.clone(),
                    role: MemberRole::Member,
                });
            }
            let base = if validate_name(&req.machine_name).is_ok() {
                req.machine_name.clone()
            } else {
                util::sanitize_name(&req.machine_name, "machine")
            };
            let mut name = base.clone();
            let mut n = 2;
            while r.machine_by_name(&name).is_some() {
                name = util::sanitize_name(&format!("{}-{n}", &base[..base.len().min(56)]), "machine");
                n += 1;
            }
            r.machines.push(Machine {
                machine_id,
                user_id: claims.sub.clone(),
                name,
                noise_key: *key,
                added_at: now,
            });
            r.version += 1;
            r.issued_at = now;
            let key = w
                .key
                .clone()
                .ok_or_else(|| ApiError::forbidden("no workspace key"))?;
            let signed = SignedRoster::sign(&r, &key)?;
            if !is_member {
                w.invites[idx].uses_left -= 1;
                self.save(w, Save::Invites);
            }
            w.roster = r;
            w.signed = signed.clone();
            self.save(w, Save::Roster);
            JoinAccepted {
                verify_key: w.verify_key.to_bytes(),
                roster: signed,
            }
        };
        self.publish_roster(ws);
        Ok(signed)
    }

    /// `join`: the joiner's side.
    pub(crate) async fn join(self: &Arc<Self>, p: JoinParams) -> ApiResult<WorkspaceResult> {
        let invite = Invite::parse(&p.link)?;
        let ws = invite.workspace_id;
        let (c, o) = self.credentials()?;
        let link_origin = net::parse_origin(&invite.relay)?;
        if link_origin.origin != o.origin {
            return Err(ApiError::bad(format!(
                "the link is for the relay {}, but this machine is logged in at {}: log in there first",
                link_origin.origin, o.origin
            )));
        }
        if self.state().workspaces.contains_key(&ws) {
            return Err(ApiError::conflict("this machine is already in that workspace"));
        }
        let folder = check_folder(&p.folder).await?;
        if self.state().workspaces.values().any(|w| w.meta.folder == folder) {
            return Err(ApiError::conflict(format!(
                "{} is already a workspace's folder",
                folder.display()
            )));
        }
        let machine_name = p.machine_name.unwrap_or_else(|| self.machine_name().to_string());
        validate_name(&machine_name)
            .map_err(|_| ApiError::bad(format!("{machine_name:?} is not a valid machine name")))?;
        let token = self.identity_token(&ws).await?;
        let me = self.machine_id();
        let mut sock = match net::ws_connect(&o, &ws_path(&ws, &me, None), &c.session_token).await {
            Ok(s) => s,
            Err(net::WsError::Refused { status: 404, .. }) => {
                return Err(ApiError::new(
                    ErrorCode::NoWorkspace,
                    "the relay does not know that workspace",
                ));
            }
            Err(net::WsError::Refused { message, .. }) => {
                return Err(ApiError::unavailable(format!(
                    "the relay refused the room: {message}"
                )));
            }
            Err(net::WsError::Other(m)) => return Err(ApiError::unavailable(m)),
        };
        let result = self.join_in_room(&mut sock, &invite, &token, &machine_name).await;
        let _ = sock.close(None).await;
        let (acc, owner_key) = result?;
        let (vk, roster) = acc.check(&invite)?;
        // This machine and the owner's machine (the one that answered) must be in the roster.
        let mine = roster
            .machine(&me)
            .is_some_and(|m| m.noise_key == self.keypair().public);
        let owner_ok = roster
            .machine_by_key(&owner_key)
            .zip(roster.owner())
            .is_some_and(|(m, o)| m.user_id == o.user_id);
        if !mine || !owner_ok {
            return Err(ApiError::new(
                ErrorCode::InvalidInvite,
                "the owner's answer does not list this machine",
            ));
        }
        let info = self
            .create_joined(ws, folder, vk, roster, acc.roster, &o.origin)
            .await?;
        self.ensure_room(ws);
        Ok(WorkspaceResult { workspace: info })
    }

    /// Runs the join handshake with each owner machine in the room until one answers.
    async fn join_in_room(
        &self,
        sock: &mut net::RoomSocket,
        invite: &Invite,
        token: &str,
        machine_name: &str,
    ) -> ApiResult<(JoinAccepted, [u8; 32])> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let owners = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let m = tokio::time::timeout(left, sock.next())
                .await
                .map_err(|_| ApiError::unavailable("the relay did not greet the room in time"))?;
            match m {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(RelayMsg::Hello { peers, .. }) = RelayMsg::from_json(t.as_str()) {
                        break peers
                            .into_iter()
                            .filter(|p| p.owner && p.machine != self.machine_id())
                            .map(|p| p.machine)
                            .collect::<Vec<_>>();
                    }
                }
                Some(Ok(_)) => {}
                _ => return Err(ApiError::unavailable("the room socket closed")),
            }
        };
        if owners.is_empty() {
            return Err(ApiError::unavailable(
                "no machine of the workspace's owner is online: try again when the owner's machine runs smurg",
            ));
        }
        let mut last = ApiError::new(ErrorCode::InvalidInvite, REFUSED);
        for owner in owners {
            match self.join_with(sock, owner, invite, token, machine_name).await {
                Ok(r) => return Ok(r),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn join_with(
        &self,
        sock: &mut net::RoomSocket,
        owner: MachineId,
        invite: &Invite,
        token: &str,
        machine_name: &str,
    ) -> ApiResult<(JoinAccepted, [u8; 32])> {
        let refused = || {
            ApiError::new(
                ErrorCode::InvalidInvite,
                format!("{REFUSED}: the link may be wrong, expired or used up"),
            )
        };
        let send = |w: Wire<'_>| -> ApiResult<Message> {
            Ok(Message::Binary(encode_frame(&owner, &w.encode())?.into()))
        };
        let psk = invite.psk();
        let mut hs = Handshake::new(Side::Initiator, self.keypair(), &invite.workspace_id, Some(&psk))?;
        let m1 = hs.write_message()?;
        sock.send(send(Wire::JoinStart {
            invite_id: invite.invite_id(),
            message: &m1,
        })?)
        .await
        .map_err(|_| ApiError::unavailable("the room socket closed"))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut channel = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let m = tokio::time::timeout(left, sock.next()).await.map_err(|_| {
                ApiError::new(ErrorCode::Timeout, "the owner's machine did not answer in time")
            })?;
            let frame = match m {
                Some(Ok(Message::Binary(b))) => b,
                Some(Ok(Message::Text(t))) => {
                    match RelayMsg::from_json(t.as_str()) {
                        Ok(RelayMsg::PeerOffline { machine }) | Ok(RelayMsg::Unreachable { machine })
                            if machine == owner =>
                        {
                            return Err(ApiError::unavailable("the owner's machine went offline"));
                        }
                        _ => {}
                    }
                    continue;
                }
                Some(Ok(_)) => continue,
                _ => return Err(ApiError::unavailable("the room socket closed")),
            };
            let Ok((src, payload)) = decode_frame(&frame) else {
                continue;
            };
            if src != owner {
                continue;
            }
            let Ok(w) = Wire::decode(payload) else {
                return Err(refused());
            };
            match (w, channel.as_mut()) {
                (Wire::Handshake(m2), None) => {
                    hs.read_message(m2).map_err(|_| refused())?;
                    let m3 = hs.write_message().map_err(|_| refused())?;
                    sock.send(send(Wire::Handshake(&m3))?)
                        .await
                        .map_err(|_| ApiError::unavailable("the room socket closed"))?;
                    let hs_done = std::mem::replace(
                        &mut hs,
                        Handshake::new(Side::Initiator, self.keypair(), &invite.workspace_id, None)?,
                    );
                    let mut ch = hs_done.into_channel().map_err(|_| refused())?;
                    if ch.remote_machine_id() != owner {
                        return Err(refused());
                    }
                    ch.set_max_message(crate::peers::MAX_PEER_MESSAGE);
                    let req = PeerMsg::Join(JoinRequest {
                        invite_id: invite.invite_id(),
                        identity_token: token.to_string(),
                        machine_name: machine_name.to_string(),
                    });
                    for r in ch.seal_msg(&req)? {
                        sock.send(send(Wire::Record(&r))?)
                            .await
                            .map_err(|_| ApiError::unavailable("the room socket closed"))?;
                    }
                    channel = Some(ch);
                }
                (Wire::Record(r), Some(ch)) => match ch.open_msg(r).map_err(|_| refused())? {
                    None => continue,
                    Some(PeerMsg::JoinAccepted(a)) => {
                        let key = ch.remote_static();
                        let _ = sock.send(send(Wire::Close)?).await;
                        return Ok((a, key));
                    }
                    Some(_) => return Err(refused()),
                },
                (Wire::Close, _) => return Err(refused()),
                _ => return Err(refused()),
            }
        }
    }

    async fn create_joined(
        &self,
        ws: WorkspaceId,
        folder: std::path::PathBuf,
        vk: smurg_proto::VerifyingKey,
        roster: Roster,
        signed: SignedRoster,
        relay: &str,
    ) -> ApiResult<smurg_proto::local::WorkspaceInfo> {
        let now = util::now_ms();
        let meta = WorkspaceMeta {
            id: ws,
            name: roster.name.clone(),
            folder,
            created_at: now,
            verify_key: hex::encode(vk.to_bytes()),
            relay: Some(relay.to_string()),
        };
        let files = WsFiles::new(self.paths(), &ws);
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::create_dir_all(files.dir()).await?;
            tokio::fs::set_permissions(files.dir(), std::fs::Permissions::from_mode(0o700)).await?;
        }
        let empty: Vec<u8> = b"[]\n".to_vec();
        let writes: Vec<(&str, Vec<u8>)> = vec![
            ("roster.bin", signed.to_bytes()?),
            ("grants.json", b"{}\n".to_vec()),
            ("invites.json", empty.clone()),
            ("mail.json", empty.clone()),
            ("tasks.json", empty.clone()),
            ("inbox.json", empty.clone()),
            ("sessions.json", empty),
            ("workspace.json", json_bytes(&meta)),
        ];
        for (n, b) in writes {
            self.persist.write_now(files.file(n), b).await?;
        }
        let w = Ws {
            meta,
            key: None,
            verify_key: vk,
            roster,
            signed,
            grants: BTreeMap::new(),
            mail: Vec::new(),
            tasks: Vec::new(),
            inbox: Vec::new(),
            sessions: Vec::new(),
            invites: Vec::new(),
        };
        let info = w.info(false);
        self.state().workspaces.insert(ws, w);
        Ok(info)
    }

    /// `member.remove`.
    pub(crate) fn member_remove(&self, ws: WorkspaceId, who: &str) -> ApiResult<MembersResult> {
        let removed = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let user = self.find_member_in(w, who)?;
            if w.roster
                .member(&user)
                .is_some_and(|m| m.role == MemberRole::Owner)
            {
                return Err(ApiError::bad("the owner cannot be removed"));
            }
            let mut r = w.roster.clone();
            let gone: Vec<MachineId> = r.machines_of(&user).map(|m| m.machine_id).collect();
            r.members.retain(|m| m.user_id != user);
            r.machines.retain(|m| m.user_id != user);
            self.sign_new(w, r)?;
            w.grants.remove(&user);
            self.save(w, Save::Grants);
            gone
        };
        self.after_removal(&ws, &removed);
        self.members(ws)
    }

    /// `machine.remove`.
    pub(crate) fn machine_remove(&self, ws: WorkspaceId, which: &str) -> ApiResult<MembersResult> {
        let removed = {
            let mut st = self.state();
            let w = self.owned_ws(&mut st, &ws)?;
            let m = which
                .parse::<MachineId>()
                .ok()
                .and_then(|id| w.roster.machine(&id))
                .or_else(|| w.roster.machine_by_name(which))
                .cloned()
                .ok_or_else(|| ApiError::not_found(format!("no machine {which:?} in this workspace")))?;
            if m.machine_id == self.machine_id() {
                return Err(ApiError::bad(
                    "this machine holds the workspace key and cannot be removed",
                ));
            }
            let mut r = w.roster.clone();
            r.machines.retain(|x| x.machine_id != m.machine_id);
            self.sign_new(w, r)?;
            vec![m.machine_id]
        };
        self.after_removal(&ws, &removed);
        self.members(ws)
    }

    fn sign_new(&self, w: &mut Ws, mut r: Roster) -> ApiResult<()> {
        let key = w
            .key
            .clone()
            .ok_or_else(|| ApiError::forbidden("no workspace key"))?;
        r.version += 1;
        r.issued_at = util::now_ms();
        let signed = SignedRoster::sign(&r, &key)?;
        w.roster = r;
        w.signed = signed;
        self.save(w, Save::Roster);
        Ok(())
    }

    fn after_removal(&self, ws: &WorkspaceId, removed: &[MachineId]) {
        self.publish_roster(ws);
        // The new roster goes to every listed machine; the removed ones lose their channels.
        self.roster_changed(ws, removed);
    }

    pub(crate) fn find_member_in(&self, w: &Ws, who: &str) -> ApiResult<UserId> {
        if let Ok(u) = UserId::new(who)
            && w.roster.member(&u).is_some()
        {
            return Ok(u);
        }
        let mut named = w.roster.members_named(who);
        let m = named
            .next()
            .ok_or_else(|| ApiError::not_found(format!("no member {who:?}")))?;
        if named.next().is_some() {
            return Err(ApiError::bad(format!(
                "two members are named {who:?}; give the account id instead"
            )));
        }
        Ok(m.user_id.clone())
    }
}

async fn check_folder(folder: &str) -> ApiResult<std::path::PathBuf> {
    let f = std::path::PathBuf::from(folder);
    if !f.is_absolute() {
        return Err(ApiError::bad("the folder must be an absolute path"));
    }
    let meta = tokio::fs::metadata(&f)
        .await
        .map_err(|_| ApiError::not_found(format!("the folder {} does not exist", f.display())))?;
    if !meta.is_dir() {
        return Err(ApiError::bad(format!("{} is not a folder", f.display())));
    }
    Ok(tokio::fs::canonicalize(&f).await?)
}
