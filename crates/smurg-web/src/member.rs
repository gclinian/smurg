//! A workspace this browser is in: the pinned key, the roster, the room, and the channels with the
//! computers of its members (section 6).

use crate::chan::ChanEv;
use crate::chan::Step;
use crate::node::{Cx, Node, SavedSpace, err, evs};
use crate::ops::{Pending, View};
use crate::room::{Peer, Room};
use smurg_proto::check::{clip, session_ok};
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::local::{
    DocEvent, DocEventKind, ErrorBody, Event, FilesEvent, MachineView, MemberView, MembersResult,
    OutputEvent, PresenceEvent, RemovedMachineView, RosterEvent, SessionsEvent, WorkspaceGone, WorkspaceInfo,
};
use smurg_proto::peer::{Hello, PeerError, PeerEvent, PeerMsg, PeerReq, PeerRes};
use smurg_proto::relay::ws_path;
use smurg_proto::roster::{Machine, Roster, SignedRoster};
use smurg_proto::types::{FileRef, Grant, GrantView, SessionInfo, validate_name, validate_rel_path};
use smurg_proto::{Base64Bytes, ErrorCode, VerifyingKey};
use std::collections::{BTreeMap, BTreeSet};

/// The largest message on a channel (a 4 MiB file plus framing), as the daemon's.
const MAX_PEER_MESSAGE: usize = 6 * 1024 * 1024;
/// The largest output chunk taken from a computer.
const MAX_OUTPUT_CHUNK: usize = 64 * 1024;

/// What the channel with a member's computer built up.
pub(crate) struct Link {
    pub grants: GrantView,
    pub sessions: Vec<SessionInfo>,
    pub features: Vec<String>,
    pub pending: BTreeMap<u64, Pending>,
    pub next_id: u64,
}

pub(crate) struct Space {
    pub id: WorkspaceId,
    pub verify_key: VerifyingKey,
    pub roster: Roster,
    pub signed: SignedRoster,
    pub gone: Option<WorkspaceGone>,
    pub room: Room<Link>,
    /// The terminals the page watches.
    pub views: BTreeMap<(MachineId, SessionId), View>,
    /// The documents the page has open.
    pub docs: BTreeSet<(MachineId, String, Option<String>)>,
}

impl Space {
    pub(crate) fn new(cx: &Cx, verify_key: VerifyingKey, roster: Roster, signed: SignedRoster) -> Space {
        let id = roster.workspace_id;
        let mut s = Space {
            id,
            verify_key,
            gone: None,
            room: Room::new(id, ws_path(&id, &cx.keys.public, None)),
            roster,
            signed,
            views: BTreeMap::new(),
            docs: BTreeSet::new(),
        };
        s.gone = s.gone_now(&cx.me);
        s.room.stopped = s.gone.is_some();
        s
    }

    pub(crate) fn load(cx: &Cx, s: &SavedSpace) -> Option<Space> {
        let key: [u8; 32] = hex::decode(&s.verify_key).ok()?.try_into().ok()?;
        let key = VerifyingKey::from_bytes(&key).ok()?;
        let signed = SignedRoster::from_bytes(&hex::decode(&s.roster).ok()?).ok()?;
        let roster = signed.verify_for(&key, &s.id).ok()?;
        Some(Space::new(cx, key, roster, signed))
    }

    pub(crate) fn to_save(&self) -> Option<SavedSpace> {
        Some(SavedSpace {
            id: self.id,
            verify_key: hex::encode(self.verify_key.to_bytes()),
            roster: hex::encode(self.signed.to_bytes().ok()?),
        })
    }

    /// Whether the roster still has this browser.
    fn gone_now(&self, me: &MachineId) -> Option<WorkspaceGone> {
        match self.roster.machine(me) {
            Some(_) => None,
            // The last roster of a workspace its owner removed lists no machine at all (section 4).
            None if self.roster.machines.is_empty() => Some(WorkspaceGone::Ended),
            None => Some(WorkspaceGone::Removed),
        }
    }

    /// Takes a newer roster signed with the pinned key.
    fn adopt(&mut self, signed: &SignedRoster) -> Result<bool, ()> {
        let r = signed.verify_for(&self.verify_key, &self.id).map_err(|_| ())?;
        if r.version <= self.roster.version {
            return Ok(false);
        }
        self.roster = r;
        self.signed = signed.clone();
        Ok(true)
    }

    pub(crate) fn info(&self) -> WorkspaceInfo {
        WorkspaceInfo {
            id: self.id,
            name: self.roster.name.clone(),
            folder: String::new(),
            owner: false,
            roster_version: self.roster.version,
            online: self.room.online,
            damaged: None,
            problems: match (&self.room.error, self.room.online) {
                (Some(e), false) => vec![format!("relay: {e}")],
                _ => Vec::new(),
            },
            gone: self.gone,
            members: u32::try_from(self.roster.members.len()).ok(),
            unshared: self.room.unshared && !self.room.online,
        }
    }

    fn mine<'a>(&'a self, cx: &Cx) -> Option<&'a Machine> {
        self.roster.machine(&cx.me)
    }

    pub(crate) fn members(&self, cx: &Cx) -> MembersResult {
        let members = self
            .roster
            .members
            .iter()
            .map(|m| MemberView {
                user_id: m.user_id.clone(),
                name: m.name.clone(),
                email: m.email.clone(),
                role: m.role,
                you: m.user_id == cx.account.user_id,
                machines: self
                    .roster
                    .machines_of(&m.user_id)
                    .map(|mm| {
                        let this = mm.machine_id == cx.me;
                        let link = self.room.peers.get(&mm.machine_id).and_then(|p| p.link.as_ref());
                        MachineView {
                            machine_id: mm.machine_id,
                            name: mm.name.clone(),
                            online: this || self.room.present.contains_key(&mm.machine_id),
                            this_machine: this,
                            grants_for_you: link.map(|l| l.grants),
                            features: link.map(|l| l.features.clone()).unwrap_or_default(),
                            browser: mm.is_browser(),
                        }
                    })
                    .collect(),
                // A browser gives nobody anything to do on it.
                grant: None,
                grant_is_default: false,
            })
            .collect();
        MembersResult {
            roster_version: self.roster.version,
            members,
            removed_machines: self
                .roster
                .removed_keys
                .iter()
                .rev()
                .map(|k| RemovedMachineView {
                    machine_id: k.machine_id,
                    name: k.name.clone(),
                    user_id: k.user_id.clone(),
                    member_name: k.member_name.clone(),
                    email: k.email.clone(),
                    removed_at: k.removed_at,
                })
                .collect(),
            invites_revoked: None,
            default_grant: Grant::MEMBER_DEFAULT,
        }
    }

    fn hello_for(&self, cx: &Cx, peer: &MachineId) -> Option<Hello> {
        let own = self.roster.machine(peer)?.user_id == cx.account.user_id;
        let mut h = Hello::new(
            self.signed.clone(),
            GrantView {
                machine: cx.me,
                grant: if own { Grant::OWN_MACHINE } else { Grant::CLOSED },
                own,
                conversations: Some(false),
            },
        );
        // A browser takes no tasks and shows no conversations.
        h.features.clear();
        Some(h)
    }

    pub(crate) fn say(&mut self, cx: &mut Cx, m: &MachineId, msg: &PeerMsg) -> bool {
        match msg.encode() {
            Ok(b) => self.room.say(cx, m, &b),
            Err(_) => false,
        }
    }

    fn greet(&mut self, cx: &mut Cx, m: &MachineId) -> bool {
        let Some(h) = self.hello_for(cx, m) else {
            return false;
        };
        let sent = self.say(cx, m, &PeerMsg::Hello(h));
        if let Some(p) = self.room.peers.get_mut(m) {
            p.greeted = sent;
        }
        sent
    }

    /// The error for a computer there is no channel with.
    pub(crate) fn offline_error(&self, m: &MachineId) -> ErrorBody {
        let name = self
            .roster
            .machine(m)
            .map(|x| x.name.clone())
            .unwrap_or_else(|| m.to_string());
        err(
            ErrorCode::Unavailable,
            format!(
                "the machine {name} is not reachable now (it is offline or has no channel to this browser yet)"
            ),
        )
    }
}

impl Node {
    pub(crate) fn space_tick(&mut self, ws: WorkspaceId) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        if s.room.tick(&mut self.cx) {
            self.space_offline(ws);
            return;
        }
        if !s.room.online {
            return;
        }
        let wanted: Vec<MachineId> = s
            .roster
            .machines
            .iter()
            .filter(|m| m.machine_id != self.cx.me && !m.is_browser())
            .map(|m| m.machine_id)
            .filter(|m| s.room.present.contains_key(m))
            .collect();
        for m in &wanted {
            s.room.peer(&self.cx, *m);
        }
        let all: Vec<MachineId> = s.room.peers.keys().copied().collect();
        for m in all {
            let dial = wanted.contains(&m);
            let Some(s) = self.spaces.get_mut(&ws) else { return };
            let step = s
                .room
                .step(&mut self.cx, &m, |c, cx| c.tick(cx.now, &cx.keys, dial));
            self.space_step(ws, m, step);
        }
        self.late_requests(ws);
    }

    pub(crate) fn space_online(&mut self, ws: WorkspaceId) {
        if let Some(s) = self.spaces.get_mut(&ws) {
            s.room.peers.values_mut().for_each(|p| p.chan.dial_now());
        }
        self.publish_roster(ws);
        self.space_tick(ws);
    }

    pub(crate) fn space_came(&mut self, ws: WorkspaceId, m: MachineId) {
        if let Some(s) = self.spaces.get_mut(&ws)
            && let Some(p) = s.room.peers.get_mut(&m)
        {
            p.chan.dial_now();
        }
        self.publish_roster(ws);
        self.space_tick(ws);
    }

    pub(crate) fn space_peer_gone(&mut self, ws: WorkspaceId, m: MachineId) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let step = s.room.step(&mut self.cx, &m, |c, _| {
            let mut st = Step::default();
            c.drop_it(&mut st);
            st
        });
        self.space_step(ws, m, step);
        self.publish_roster(ws);
    }

    /// The socket is gone, and with it every channel.
    pub(crate) fn space_offline(&mut self, ws: WorkspaceId) {
        let Some(s) = self.spaces.get(&ws) else { return };
        let all: Vec<MachineId> = s.room.peers.keys().copied().collect();
        for m in all {
            self.space_down(ws, m);
        }
        if let Some(s) = self.spaces.get_mut(&ws) {
            s.room.peers.clear();
        }
        self.publish_roster(ws);
    }

    pub(crate) fn space_step(&mut self, ws: WorkspaceId, m: MachineId, step: Step) {
        for ev in evs(step) {
            match ev {
                ChanEv::Up => self.space_up(ws, m),
                ChanEv::Msg(b) => match PeerMsg::decode(&b) {
                    Ok(msg) => self.space_msg(ws, m, msg),
                    Err(_) => self.space_close(ws, m),
                },
                ChanEv::Down => self.space_down(ws, m),
            }
        }
    }

    fn space_close(&mut self, ws: WorkspaceId, m: MachineId) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let step = s.room.step(&mut self.cx, &m, |c, _| {
            let mut st = Step::default();
            c.close(&mut st);
            st
        });
        self.space_step(ws, m, step);
    }

    fn space_up(&mut self, ws: WorkspaceId, m: MachineId) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let Some(p) = s.room.peers.get_mut(&m) else { return };
        p.greeted = false;
        p.link = None;
        let key = p.chan.key();
        // A key the roster lists gets the hello now. An unknown one may be a machine of a newer roster:
        // it shows that roster in its hello first.
        let known = key.and_then(|k| s.roster.machine_by_key(&k));
        // Two browsers have nothing to say to each other.
        let Some(browser) = known.map(Machine::is_browser) else {
            return;
        };
        if browser || !s.greet(&mut self.cx, &m) {
            self.space_close(ws, m);
        }
    }

    /// A channel ended: the requests that wait are answered, and what the computer showed is gone.
    fn space_down(&mut self, ws: WorkspaceId, m: MachineId) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let Some(p) = s.room.peers.get_mut(&m) else { return };
        p.greeted = false;
        let Some(link) = p.link.take() else { return };
        s.views.retain(|(x, _), _| *x != m);
        let docs: Vec<_> = s.docs.iter().filter(|(x, ..)| *x == m).cloned().collect();
        s.docs.retain(|(x, ..)| *x != m);
        let e = s.offline_error(&m);
        for (_, p) in link.pending {
            self.answer_lost(ws, m, p, e.clone());
        }
        for (machine, path, worktree) in docs {
            self.event(Event::Doc(DocEvent {
                workspace: ws,
                machine,
                file: FileRef { worktree, path },
                kind: DocEventKind::Closed,
                data: Base64Bytes::new(Vec::new()),
            }));
        }
        self.publish(Event::Sessions(SessionsEvent {
            workspace: ws,
            machine: m,
            sessions: Vec::new(),
        }));
        self.publish_roster(ws);
    }

    pub(crate) fn publish_roster(&mut self, ws: WorkspaceId) {
        let Some(s) = self.spaces.get(&ws) else { return };
        let m = s.members(&self.cx);
        self.publish(Event::Roster(RosterEvent {
            workspace: ws,
            roster_version: m.roster_version,
            members: m.members,
            removed_machines: m.removed_machines,
            default_grant: m.default_grant,
        }));
    }

    fn space_msg(&mut self, ws: WorkspaceId, m: MachineId, msg: PeerMsg) {
        let ready = self
            .spaces
            .get_mut(&ws)
            .is_some_and(|s| s.room.link(&m).is_some());
        match (ready, msg) {
            (false, PeerMsg::Hello(h)) => self.space_hello(ws, m, h),
            (true, PeerMsg::Req { id, body }) => {
                let result = match body {
                    PeerReq::ListSessions => Ok(PeerRes::Sessions(Vec::new())),
                    PeerReq::Detach { .. } | PeerReq::DocClose { .. } => Ok(PeerRes::Ok),
                    _ => Err(PeerError::forbidden(
                        "this machine is a browser: it has no agents, folders or terminals",
                    )),
                };
                if let Some(s) = self.spaces.get_mut(&ws) {
                    s.say(&mut self.cx, &m, &PeerMsg::Res { id, result });
                }
            }
            (true, PeerMsg::Res { id, result }) => {
                let p = self
                    .spaces
                    .get_mut(&ws)
                    .and_then(|s| s.room.link(&m))
                    .and_then(|l| l.pending.remove(&id));
                if let Some(p) = p {
                    let r = result.map_err(|e| err(e.code, clip(&e.message)));
                    self.answer(ws, m, p, r);
                }
            }
            (true, PeerMsg::Ev(e)) => self.space_event(ws, m, e),
            // Anything else breaks the protocol.
            _ => self.space_close(ws, m),
        }
    }

    fn space_hello(&mut self, ws: WorkspaceId, m: MachineId, h: Hello) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        if h.check_protocol().is_err() {
            s.room.error = Some(format!(
                "a machine speaks protocol {}, this page {}: update smurg there",
                h.protocol,
                smurg_proto::PROTOCOL
            ));
            return self.space_close(ws, m);
        }
        let Ok(adopted) = s.adopt(&h.roster) else {
            return self.space_close(ws, m);
        };
        let key = s.room.peers.get(&m).and_then(|p| p.chan.key());
        let listed = key
            .and_then(|k| s.roster.machine_by_key(&k))
            .is_some_and(|x| x.machine_id == m && !x.is_browser());
        let greeted = s.room.peers.get(&m).is_some_and(|p| p.greeted);
        if !listed || h.grants_for_you.machine != m || !(greeted || s.greet(&mut self.cx, &m)) {
            self.space_close(ws, m);
            if adopted {
                self.roster_changed(ws);
            }
            return;
        }
        if let Some(Peer { chan, link, .. }) = s.room.peers.get_mut(&m) {
            chan.ready(MAX_PEER_MESSAGE);
            *link = Some(Link {
                grants: h.grants_for_you,
                sessions: Vec::new(),
                features: h.features.into_iter().take(64).collect(),
                pending: BTreeMap::new(),
                next_id: 1,
            });
        }
        s.say(&mut self.cx, &m, &PeerMsg::Ev(PeerEvent::Sessions(Vec::new())));
        self.publish_roster(ws);
        if adopted {
            self.roster_changed(ws);
        }
    }

    /// A newer roster is in: who it drops is cut off; when it drops this browser, the room ends.
    fn roster_changed(&mut self, ws: WorkspaceId) {
        self.dirty = true;
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        s.gone = s.gone_now(&self.cx.me);
        let dropped: Vec<MachineId> = s
            .room
            .peers
            .iter()
            .filter(|(m, p)| p.link.is_some() && s.roster.machine(m).is_none())
            .map(|(m, _)| *m)
            .collect();
        if s.mine(&self.cx).is_none() {
            s.room.stop(&mut self.cx);
            self.space_offline(ws);
            return;
        }
        for m in dropped {
            self.space_close(ws, m);
        }
        self.publish_roster(ws);
    }

    fn space_event(&mut self, ws: WorkspaceId, m: MachineId, e: PeerEvent) {
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let doc = |file: FileRef, kind: DocEventKind, data: Vec<u8>| (file, kind, data);
        let (file, kind, data) = match e {
            PeerEvent::Sessions(list) => {
                if list.len() > 2000 {
                    return;
                }
                let sessions: Vec<SessionInfo> = list.into_iter().filter(|x| session_ok(&m, x)).collect();
                if let Some(l) = s.room.link(&m) {
                    l.sessions = sessions.clone();
                }
                return self.publish(Event::Sessions(SessionsEvent {
                    workspace: ws,
                    machine: m,
                    sessions,
                }));
            }
            PeerEvent::Output {
                session,
                offset,
                data,
            } => {
                if data.len() > MAX_OUTPUT_CHUNK {
                    return;
                }
                let Some(v) = s.views.get_mut(&(m, session)) else {
                    return;
                };
                if let Some((offset, data)) = v.take(offset, data) {
                    self.output(ws, m, session, offset, data);
                }
                return;
            }
            PeerEvent::Roster(r) => {
                if let Ok(true) = s.adopt(&r) {
                    self.roster_changed(ws);
                }
                return;
            }
            PeerEvent::Grants(g) => {
                if g.machine == m
                    && let Some(l) = s.room.link(&m)
                {
                    l.grants = g;
                    self.publish_roster(ws);
                }
                return;
            }
            PeerEvent::FilesChanged { worktree, paths } => {
                let bad = |p: &String| !p.is_empty() && validate_rel_path(p).is_err();
                if paths.len() > 1024
                    || worktree.as_deref().is_some_and(|w| validate_name(w).is_err())
                    || paths.iter().any(bad)
                {
                    return;
                }
                return self.publish(Event::Files(FilesEvent {
                    workspace: ws,
                    machine: m,
                    worktree,
                    paths,
                }));
            }
            PeerEvent::Presence(p) => {
                if p.len() <= 1000 {
                    self.publish(Event::Presence(PresenceEvent {
                        workspace: ws,
                        machine: m,
                        presence: p,
                    }));
                }
                return;
            }
            PeerEvent::Worktrees(_) => return,
            PeerEvent::DocUpdate { file, update } => doc(file, DocEventKind::Update, update),
            PeerEvent::DocAwareness { file, update } => doc(file, DocEventKind::Awareness, update),
            PeerEvent::DocConflict { file, message } => {
                doc(file, DocEventKind::Conflict, clip(&message).into_bytes())
            }
            PeerEvent::DocSaveFailed { file, message } => {
                doc(file, DocEventKind::SaveFailed, clip(&message).into_bytes())
            }
            PeerEvent::DocSaved { file } => doc(file, DocEventKind::Saved, Vec::new()),
            PeerEvent::DocReloaded { file } => doc(file, DocEventKind::Reloaded, Vec::new()),
            PeerEvent::DocClosed { file } => doc(file, DocEventKind::Closed, Vec::new()),
        };
        let key = (m, file.path.clone(), file.worktree.clone());
        let open = match kind {
            DocEventKind::Closed => s.docs.remove(&key),
            _ => s.docs.contains(&key),
        };
        if open {
            self.event(Event::Doc(DocEvent {
                workspace: ws,
                machine: m,
                file,
                kind,
                data: Base64Bytes::new(data),
            }));
        }
    }

    pub(crate) fn output(&mut self, ws: WorkspaceId, m: MachineId, s: SessionId, offset: u64, data: Vec<u8>) {
        self.event(Event::Output(OutputEvent {
            workspace: ws,
            machine: m,
            session: s,
            offset,
            data: Base64Bytes::new(data),
        }));
    }
}
