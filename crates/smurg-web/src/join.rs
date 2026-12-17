//! Joining a workspace from the browser (section 4): with a workspace's code or id, which the relay
//! turns into an invite link, or with a link itself. The owner's computer may have to ask its owner
//! first; the browser stays in the room and hears at once when they allow it.

use crate::member::Space;
use crate::node::{Ask, Cx, Node, SavedJoin, err};
use crate::room::Room;
use smurg_proto::ErrorCode;
use smurg_proto::check::clip;
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::invite::Invite;
use smurg_proto::local::{
    ErrorBody, JoinPending, JoinStartResult, RequestId, WorkspaceInfo, WorkspaceResult,
};
use smurg_proto::noise::{Channel, Handshake, Side};
use smurg_proto::peer::{JoinAccepted, JoinRequest, PeerMsg, Wire};
use smurg_proto::relay::{
    CodeLookupResponse, IdentityRequest, IdentityResponse, decode_frame, paths, ws_path,
};
use smurg_proto::roster::browser_name;

/// An owner's computer must answer within this, in ms.
const ATTEMPT_MS: u64 = 30_000;
/// While the owner is asked: how often the browser asks again whether they answered (when they allow it,
/// their computer speaks first and the browser asks at once).
const AGAIN_MS: u64 = 12_000;
/// An identity token is used for this long, in ms (it lives 300 s).
const TOKEN_MS: u64 = 240_000;
/// A join that ended is shown this long, in ms.
const SHOWN_MS: u64 = 600_000;
/// Refusals in a row that end a join (one may be the owner's computer slowing down a quick retry).
const REFUSALS: u32 = 3;

const REFUSED: &str = "the invite was refused: the code or link may be wrong or replaced, or the computer that made it is not running smurg now";

/// One try with an owner's computer.
struct Attempt {
    owner: MachineId,
    deadline: u64,
    hs: Option<Box<Handshake>>,
    ch: Option<Box<Channel>>,
    /// The verify key of the offer this browser confirmed.
    confirmed: Option<[u8; 32]>,
}

enum Verdict {
    Accepted(Box<JoinAccepted>, [u8; 32]),
    /// The owner is asked.
    Pending,
    /// The owner's computer said no.
    No,
    /// The handshake or the channel failed: a wrong invite, or a retry that came too soon.
    Failed,
}

pub(crate) struct Join {
    pub invite: Invite,
    link: String,
    pub view: JoinPending,
    pub room: Room<()>,
    /// Requests of the page that wait: `true` for `join.start`, which is also answered when the owner
    /// must be asked.
    waits: Vec<(RequestId, bool)>,
    token: Option<(String, u64)>,
    token_asked: Option<u64>,
    attempt: Option<Attempt>,
    next_try: u64,
    /// The owner was asked (here or before the page was loaded again).
    asked: bool,
    refusals: u32,
    ended: Option<u64>,
}

impl Join {
    fn new(cx: &Cx, invite: Invite, link: String) -> Join {
        let ws = invite.workspace_id;
        Join {
            link,
            view: JoinPending {
                workspace: ws,
                name: ws.to_string(),
                machine: None,
                folder: String::new(),
                since: cx.now,
                waiting: true,
                error: None,
                last_error: None,
            },
            room: Room::new(ws, ws_path(&ws, &cx.keys.public, None)),
            invite,
            waits: Vec::new(),
            token: None,
            token_asked: None,
            attempt: None,
            next_try: 0,
            asked: false,
            refusals: 0,
            ended: None,
        }
    }

    pub(crate) fn load(cx: &Cx, s: &SavedJoin) -> Option<Join> {
        let mut j = Join::new(cx, Invite::parse(&s.link).ok()?, s.link.clone());
        j.view.since = s.since;
        j.view.name = clip(&s.name);
        j.asked = true;
        Some(j)
    }

    pub(crate) fn to_save(&self) -> Option<SavedJoin> {
        self.ended.is_none().then(|| SavedJoin {
            link: self.link.clone(),
            since: self.view.since,
            name: self.view.name.clone(),
        })
    }

    pub(crate) fn wake(&mut self) {
        self.room.wake();
        self.next_try = 0;
    }

    /// The socket is gone, and a try with it.
    pub(crate) fn offline(&mut self) {
        self.attempt = None;
    }
}

impl Node {
    /// `join` and `join.start`.
    pub(crate) fn join(&mut self, rid: RequestId, given: String, start: bool) {
        let given = given.trim().to_string();
        if given.contains('/') {
            return self.join_link(rid, given, start);
        }
        if given.is_empty()
            || !given
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_ ".contains(&b))
        {
            let e = err(
                ErrorCode::BadRequest,
                "give a workspace's code or id, or an invite link",
            );
            return self.cx.respond::<()>(rid, Err(e));
        }
        let path = format!("{}{}", paths::CODES_PREFIX, given.replace(' ', ""));
        self.cx.ask(Ask::Code { rid, start }, "GET", path, None);
    }

    pub(crate) fn join_code_found(&mut self, rid: RequestId, start: bool, r: Result<&str, ErrorBody>) {
        let found = r.and_then(|b| {
            serde_json::from_str::<CodeLookupResponse>(b)
                .map_err(|_| err(ErrorCode::Unavailable, "the relay sent an unexpected answer"))
        });
        match found {
            Ok(f) => self.join_link(rid, f.link, start),
            Err(e) => self.cx.respond::<()>(rid, Err(e)),
        }
    }

    fn join_link(&mut self, rid: RequestId, link: String, start: bool) {
        let invite = match Invite::parse(&link) {
            Ok(i) => i,
            Err(e) => {
                let e = err(e.code(), e.to_string());
                return self.cx.respond::<()>(rid, Err(e));
            }
        };
        if invite.relay.trim_end_matches('/') != self.relay {
            let e = err(
                ErrorCode::BadRequest,
                format!("the link is for another relay, {}", clip(&invite.relay)),
            );
            return self.cx.respond::<()>(rid, Err(e));
        }
        let ws = invite.workspace_id;
        if let Some(s) = self.spaces.get(&ws)
            && s.gone.is_none()
        {
            let info = s.info();
            return self.join_answer(rid, start, Some(info));
        }
        let cx = &self.cx;
        let j = self
            .joins
            .entry(ws)
            .or_insert_with(|| Join::new(cx, invite.clone(), link.clone()));
        if j.link != link || j.ended.is_some() {
            // A new code, or a new try after the old one ended.
            let waits = std::mem::take(&mut j.waits);
            j.room.stop(&mut self.cx);
            *j = Join::new(&self.cx, invite, link);
            j.waits = waits;
        }
        j.waits.push((rid, start));
        self.dirty = true;
        self.join_tick(ws);
    }

    fn join_answer(&mut self, rid: RequestId, start: bool, info: Option<WorkspaceInfo>) {
        match (start, info) {
            (true, workspace) => self.cx.respond(
                rid,
                Ok(JoinStartResult {
                    joined: workspace.is_some(),
                    workspace,
                }),
            ),
            (false, Some(workspace)) => self.cx.respond(rid, Ok(WorkspaceResult { workspace })),
            (false, None) => {}
        }
    }

    /// The page need not wait any longer: the owner is asked, or is not there now.
    fn join_waits(&mut self, ws: WorkspaceId) {
        let Some(j) = self.joins.get_mut(&ws) else { return };
        let (go, stay) = std::mem::take(&mut j.waits).into_iter().partition(|(_, s)| *s);
        j.waits = stay;
        let go: Vec<(RequestId, bool)> = go;
        for (rid, start) in go {
            self.join_answer(rid, start, None);
        }
    }

    /// The join is over without a workspace. A join nobody was asked about yet leaves nothing behind.
    fn join_end(&mut self, ws: WorkspaceId, e: ErrorBody) {
        let Some(j) = self.joins.get_mut(&ws) else { return };
        j.room.stop(&mut self.cx);
        j.attempt = None;
        let waits = std::mem::take(&mut j.waits);
        if j.asked {
            j.view.waiting = false;
            j.view.error = Some(e.message.clone());
            j.ended = Some(self.cx.now);
        } else {
            self.joins.remove(&ws);
        }
        self.dirty = true;
        for (rid, _) in waits {
            self.cx.respond::<()>(rid, Err(e.clone()));
        }
    }

    /// The person no longer wants to join.
    pub(crate) fn join_cancel(&mut self, ws: WorkspaceId) {
        self.join_end(
            ws,
            err(ErrorCode::NotFound, "this browser no longer asks to join"),
        );
        self.joins.remove(&ws);
    }

    pub(crate) fn join_token(&mut self, ws: WorkspaceId, r: Result<&str, ErrorBody>) {
        let Some(j) = self.joins.get_mut(&ws) else { return };
        j.token_asked = None;
        let r = r.and_then(|b| {
            serde_json::from_str::<IdentityResponse>(b)
                .map_err(|_| err(ErrorCode::Unavailable, "the relay sent an unexpected answer"))
        });
        match r {
            Ok(t) => {
                j.token = Some((t.identity_token, self.cx.now));
                self.join_tick(ws);
            }
            Err(e) if e.code == ErrorCode::NoWorkspace => self.join_end(ws, e),
            Err(e) => {
                j.view.last_error = Some(e.message);
                j.next_try = self.cx.now + 5_000;
            }
        }
    }

    pub(crate) fn join_tick(&mut self, ws: WorkspaceId) {
        let now = self.cx.now;
        let Some(j) = self.joins.get_mut(&ws) else { return };
        if let Some(at) = j.ended {
            if now >= at + SHOWN_MS {
                self.joins.remove(&ws);
                self.dirty = true;
            }
            return;
        }
        if j.attempt.as_ref().is_some_and(|a| now >= a.deadline) {
            j.attempt = None;
            j.next_try = now + 5_000;
            j.view.last_error = Some("the owner's computer did not answer in time".into());
            self.join_waits(ws);
            return;
        }
        let Some(token) = j
            .token
            .as_ref()
            .filter(|(_, at)| now < at + TOKEN_MS)
            .map(|(t, _)| t.clone())
        else {
            // First the token: it also says whether the relay knows the workspace at all.
            if now >= j.next_try && j.token_asked.is_none_or(|t| now >= t + 15_000) {
                j.token_asked = Some(now);
                let body = IdentityRequest {
                    workspace_id: ws,
                    machine_id: self.cx.me,
                };
                self.cx.post(Ask::JoinToken(ws), paths::IDENTITY, &body);
            }
            return;
        };
        if j.room.tick(&mut self.cx) {
            j.offline();
            return;
        }
        if !j.room.online || j.attempt.is_some() || now < j.next_try {
            return;
        }
        let Some(owner) = j.room.present.iter().find(|(_, owner)| **owner).map(|(m, _)| *m) else {
            j.view.last_error = Some(smurg_proto::local::NO_OWNER_ONLINE.to_string());
            j.next_try = 0;
            return self.join_waits(ws);
        };
        let psk = j.invite.psk();
        let start = Handshake::new(Side::Initiator, &self.cx.keys, &ws, Some(&psk))
            .and_then(|mut hs| hs.write_message().map(|m1| (hs, m1)));
        let Ok((hs, m1)) = start else { return };
        let frame = Wire::JoinStart {
            invite_id: j.invite.invite_id(),
            message: &m1,
        }
        .encode();
        j.attempt = Some(Attempt {
            owner,
            deadline: now + ATTEMPT_MS,
            hs: Some(Box::new(hs)),
            ch: None,
            confirmed: None,
        });
        // Kept for the request after the handshake.
        j.token = Some((token, now));
        j.room.send(&mut self.cx, &owner, vec![frame]);
    }

    /// A machine went. Without the owner's computer a try is over; the browser waits until it is back.
    pub(crate) fn join_gone(&mut self, ws: WorkspaceId, m: MachineId) {
        if let Some(j) = self.joins.get_mut(&ws)
            && j.attempt.as_ref().is_some_and(|a| a.owner == m)
        {
            j.attempt = None;
            j.next_try = self.cx.now + 1_000;
        }
        self.join_tick(ws);
    }

    pub(crate) fn join_frame(&mut self, ws: WorkspaceId, data: &[u8]) {
        let Some(j) = self.joins.get_mut(&ws) else { return };
        let Ok((src, payload)) = decode_frame(data) else {
            return;
        };
        let w = Wire::decode(payload);
        let Some(mut a) = j.attempt.take_if(|a| a.owner == src) else {
            // The owner's computer wants an ordinary channel: the owner let this browser in.
            if matches!(w, Ok(Wire::HandshakeStart(_) | Wire::Connect))
                && j.room.present.get(&src) == Some(&true)
            {
                j.next_try = 0;
                self.join_tick(ws);
            }
            return;
        };
        let verdict = match w {
            Ok(Wire::HandshakeStart(_) | Wire::Connect) => None,
            Ok(w) => attempt_step(&mut self.cx, j, &mut a, w).unwrap_or(Some(Verdict::Failed)),
            Err(_) => Some(Verdict::Failed),
        };
        let Some(v) = verdict else {
            j.attempt = Some(a);
            return;
        };
        j.room.send(&mut self.cx, &src, vec![Wire::Close.encode()]);
        match v {
            Verdict::Accepted(acc, key) => self.join_done(ws, &acc, &key),
            Verdict::Pending => {
                j.asked = true;
                j.refusals = 0;
                j.view.last_error = None;
                j.next_try = self.cx.now + AGAIN_MS;
                self.dirty = true;
                self.join_waits(ws);
            }
            Verdict::No => {
                let e = err(
                    ErrorCode::InvalidInvite,
                    match j.asked {
                        true => "the owner did not let you in",
                        false => REFUSED,
                    },
                );
                self.join_end(ws, e);
            }
            Verdict::Failed => {
                j.refusals += 1;
                if !j.asked || j.refusals >= REFUSALS {
                    self.join_end(ws, err(ErrorCode::InvalidInvite, REFUSED));
                } else {
                    j.next_try = self.cx.now + AGAIN_MS;
                }
            }
        }
    }

    /// The owner's computer let this browser in: the roster is checked and the workspace is here.
    fn join_done(&mut self, ws: WorkspaceId, acc: &JoinAccepted, owner_key: &[u8; 32]) {
        let Some(j) = self.joins.get_mut(&ws) else { return };
        let checked = acc.check(&j.invite).ok().filter(|(_, r)| {
            // This browser and the owner's computer (the one that answered) must be in the roster.
            let mine = r.machine_by_key(&self.cx.keys.public).is_some();
            let owner = r
                .machine_by_key(owner_key)
                .zip(r.owner())
                .is_some_and(|(m, o)| m.user_id == o.user_id);
            mine && owner
        });
        let Some((key, roster)) = checked else {
            let e = err(
                ErrorCode::InvalidInvite,
                "the owner's answer does not list this browser",
            );
            return self.join_end(ws, e);
        };
        j.room.stop(&mut self.cx);
        let waits = std::mem::take(&mut j.waits);
        self.joins.remove(&ws);
        let s = Space::new(&self.cx, key, roster, acc.roster.clone());
        let info = s.info();
        if let Some(mut old) = self.spaces.insert(ws, s) {
            old.room.stop(&mut self.cx);
        }
        self.dirty = true;
        for (rid, start) in waits {
            self.join_answer(rid, start, Some(info.clone()));
        }
        self.publish_roster(ws);
        self.space_tick(ws);
    }
}

/// One frame of the owner's computer in a try; `Err` when it breaks the protocol.
fn attempt_step(cx: &mut Cx, j: &mut Join, a: &mut Attempt, w: Wire<'_>) -> Result<Option<Verdict>, ()> {
    match (w, a.hs.take(), a.ch.as_mut()) {
        (Wire::Handshake(m2), Some(mut hs), None) => {
            hs.read_message(m2).map_err(drop)?;
            let m3 = hs.write_message().map_err(drop)?;
            let mut ch = hs.into_channel().map_err(drop)?;
            if ch.remote_machine_id() != a.owner {
                return Err(());
            }
            ch.set_max_message(6 * 1024 * 1024);
            let req = PeerMsg::Join(JoinRequest {
                invite_id: j.invite.invite_id(),
                identity_token: j.token.as_ref().map(|(t, _)| t.clone()).unwrap_or_default(),
                // The name says that this is a browser.
                machine_name: browser_name(&cx.me),
            });
            let mut frames = vec![Wire::Handshake(&m3).encode()];
            frames.extend(seal(&mut ch, &req)?);
            j.room.send(cx, &a.owner, frames);
            a.ch = Some(Box::new(ch));
            Ok(None)
        }
        (Wire::Record(r), None, Some(ch)) => {
            let key = ch.remote_static();
            match (ch.open_msg(r).map_err(drop)?, a.confirmed) {
                (None, _) => Ok(None),
                (Some(PeerMsg::JoinOffer(offer)), None) => match offer.check(&j.invite, &key) {
                    // Everything that can be checked before the owner's computer does anything.
                    Ok((_, roster)) => {
                        j.view.name = clip(&roster.name);
                        j.view.machine = roster.machine_by_key(&key).map(|m| clip(&m.name));
                        let frames = seal(ch, &PeerMsg::JoinConfirm)?;
                        a.confirmed = Some(offer.verify_key);
                        j.room.send(cx, &a.owner, frames);
                        Ok(None)
                    }
                    Err(e) => {
                        let frames = seal(ch, &PeerMsg::JoinDecline(e.to_string()))?;
                        j.room.send(cx, &a.owner, frames);
                        Err(())
                    }
                },
                (Some(PeerMsg::JoinAccepted(acc)), Some(k)) if acc.verify_key == k => {
                    Ok(Some(Verdict::Accepted(Box::new(acc), key)))
                }
                (Some(PeerMsg::JoinPending(_)), Some(_)) => Ok(Some(Verdict::Pending)),
                (Some(PeerMsg::JoinRefused(_)), _) => Ok(Some(Verdict::No)),
                _ => Err(()),
            }
        }
        _ => Err(()),
    }
}

fn seal(ch: &mut Channel, msg: &PeerMsg) -> Result<Vec<Vec<u8>>, ()> {
    let records = ch.seal_msg(msg).map_err(drop)?;
    Ok(records.iter().map(|r| Wire::Record(r).encode()).collect())
}
