//! The account's own computers (section 6a). The browser only asks: it drives the local API of a computer
//! that lets it in, and lets nobody in itself.

use crate::chan::{ChanEv, Step};
use crate::node::{Ask, Cx, KnownComputer, Node, err, evs};
use crate::room::Room;
use smurg_proto::ErrorCode;
use smurg_proto::check::{clip, fingerprint, remote_line, tag_line};
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::local::{
    Account, Auth, ComputerView, ComputersEvent, ErrorBody, Event, LOCAL_API, MAX_LINE_BYTES, Request,
    RequestId, Response, ViaEvent,
};
use smurg_proto::noise::StaticKeypair;
use smurg_proto::own::{
    MAX_OWN_MESSAGE, MAX_OWN_WORKSPACES, OWN_PROTOCOL, OwnAccess, OwnHello, OwnMsg, OwnWorkspace, line_pieces,
};
use smurg_proto::relay::{
    IdentityClaims, IdentityResponse, OwnIdentityRequest, jwt_kid, jwt_verify_jwks, own_audience,
    own_ws_path, paths,
};
use smurg_proto::roster::browser_name;
use smurg_proto::types::is_clean_line;

/// An identity token is used again for this long, in ms (it lives 300 s).
const TOKEN_REUSE_MS: u64 = 120_000;
/// The computers remembered while they are away.
const MAX_KNOWN: usize = 64;

/// A connection to a computer's local API.
struct Via {
    conn: u64,
    buf: Vec<u8>,
    inflight: Vec<RequestId>,
}

/// What the channel with a computer built up.
pub(crate) struct Link {
    name: String,
    version: String,
    api: u32,
    lets_me: Option<OwnAccess>,
    workspaces: Vec<OwnWorkspace>,
    told: bool,
    via: Option<Via>,
    next_conn: u64,
}

pub(crate) struct Own {
    pub room: Room<Link>,
    pub known: Vec<KnownComputer>,
    token: Option<(String, u64)>,
    token_asked: Option<u64>,
    /// Hellos that wait for the relay's keys.
    hellos: Vec<(MachineId, OwnHello)>,
}

impl Own {
    pub(crate) fn new(account: &Account, keys: &StaticKeypair, known: Vec<KnownComputer>) -> Own {
        Own {
            room: Room::new(
                WorkspaceId::own_room(&account.user_id),
                own_ws_path(&keys.public, None),
            ),
            known,
            token: None,
            token_asked: None,
            hellos: Vec::new(),
        }
    }

    /// The account's computers (not its browsers), for the page.
    pub(crate) fn view(&self) -> Vec<ComputerView> {
        self.known
            .iter()
            .map(|k| {
                let l = self.room.peers.get(&k.machine_id).and_then(|p| p.link.as_ref());
                ComputerView {
                    machine_id: k.machine_id,
                    name: k.name.clone(),
                    online: l.is_some(),
                    access: OwnAccess::Off,
                    lets_you: l.and_then(|l| l.lets_me),
                    fingerprint: fingerprint(&k.machine_id),
                    version: l.map(|l| l.version.clone()),
                    api: l.map(|l| l.api),
                    first_seen: k.first_seen,
                    last_seen: k.last_seen,
                    // What it had when it was last here, while it is away.
                    workspaces: l
                        .map(|l| l.workspaces.clone())
                        .unwrap_or_else(|| k.workspaces.clone()),
                }
            })
            .collect()
    }
}

fn say(room: &mut Room<Link>, cx: &mut Cx, m: &MachineId, msg: &OwnMsg) -> bool {
    match msg.encode() {
        Ok(b) => room.say(cx, m, &b),
        Err(_) => false,
    }
}

impl Node {
    /// `computer.forget`: a computer that is gone leaves the list, and the workspaces it had with it.
    pub(crate) fn own_forget(&mut self, m: &MachineId) -> Result<(), ErrorBody> {
        let peer = self.own.room.peers.get(m);
        if peer.is_some_and(|p| p.link.is_some()) {
            return Err(err(
                ErrorCode::BadRequest,
                "that computer is online: it would be on the list again at once",
            ));
        }
        let before = self.own.known.len();
        self.own.known.retain(|k| k.machine_id != *m);
        if self.own.known.len() == before {
            return Err(err(ErrorCode::NotFound, "no such computer on the list"));
        }
        self.dirty = true;
        self.computers_changed();
        Ok(())
    }

    pub(crate) fn own_tick(&mut self) {
        if self.own.room.tick(&mut self.cx) {
            self.own_offline();
            return;
        }
        if !self.own.room.online {
            return;
        }
        let all: Vec<MachineId> = self.own.room.present.keys().copied().collect();
        for m in all {
            self.own_dial(m);
        }
    }

    pub(crate) fn own_present(&mut self) {
        self.computers_changed();
        self.own_tick();
    }

    pub(crate) fn own_dial(&mut self, m: MachineId) {
        self.own.room.peer(&self.cx, m);
        let step = self
            .own
            .room
            .step(&mut self.cx, &m, |c, cx| c.tick(cx.now, &cx.keys, true));
        self.own_step(m, step);
    }

    pub(crate) fn own_gone(&mut self, m: MachineId) {
        let step = self.own.room.step(&mut self.cx, &m, |c, _| {
            let mut s = Step::default();
            c.drop_it(&mut s);
            s
        });
        self.own_step(m, step);
    }

    pub(crate) fn own_offline(&mut self) {
        let all: Vec<MachineId> = self.own.room.peers.keys().copied().collect();
        for m in all {
            self.own_down(m);
        }
        self.own.room.peers.clear();
        self.computers_changed();
    }

    pub(crate) fn computers_changed(&mut self) {
        let ev = Event::Computers(ComputersEvent {
            computers: self.own.view(),
            online: self.own.room.online,
            error: self.own.room.error.clone().filter(|_| !self.own.room.online),
        });
        self.publish(ev);
    }

    pub(crate) fn own_step(&mut self, m: MachineId, step: Step) {
        for ev in evs(step) {
            match ev {
                ChanEv::Up => {
                    if let Some(p) = self.own.room.peers.get_mut(&m) {
                        p.greeted = false;
                        p.link = None;
                    }
                    self.own_greet();
                }
                ChanEv::Msg(b) => match OwnMsg::decode(&b) {
                    Ok(msg) => self.own_msg(m, msg),
                    Err(_) => self.own_close(m),
                },
                ChanEv::Down => self.own_down(m),
            }
        }
    }

    fn own_close(&mut self, m: MachineId) {
        let step = self.own.room.step(&mut self.cx, &m, |c, _| {
            let mut s = Step::default();
            c.close(&mut s);
            s
        });
        self.own_step(m, step);
    }

    fn own_down(&mut self, m: MachineId) {
        self.own.hellos.retain(|(x, _)| *x != m);
        let Some(p) = self.own.room.peers.get_mut(&m) else {
            return;
        };
        p.greeted = false;
        if let Some(l) = p.link.take() {
            let now = self.cx.now;
            if let Some(k) = self.own.known.iter_mut().find(|k| k.machine_id == m) {
                k.last_seen = now;
                self.dirty = true;
            }
            self.end_via(m, l.via, &format!("the channel to {} closed", l.name));
            self.computers_changed();
        }
    }

    /// Sends the hello on every channel that is up and has none yet, with a fresh enough token.
    fn own_greet(&mut self) {
        let now = self.cx.now;
        let Some((token, _)) = self.own.token.clone().filter(|(_, at)| now < at + TOKEN_REUSE_MS) else {
            if self.own.token_asked.is_none_or(|t| now >= t + 10_000) {
                self.own.token_asked = Some(now);
                let body = OwnIdentityRequest {
                    machine_id: self.cx.me,
                };
                self.cx.post(Ask::OwnToken, paths::OWN_IDENTITY, &body);
            }
            return;
        };
        let hello = OwnMsg::Hello(OwnHello {
            protocol: OWN_PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_string(),
            api: LOCAL_API,
            name: browser_name(&self.cx.me),
            identity_token: token,
        });
        let all: Vec<MachineId> = self
            .own
            .room
            .peers
            .iter()
            .filter(|(_, p)| !p.greeted && p.chan.key().is_some())
            .map(|(m, _)| *m)
            .collect();
        for m in all {
            let sent = say(&mut self.own.room, &mut self.cx, &m, &hello);
            if let Some(p) = self.own.room.peers.get_mut(&m) {
                p.greeted = sent;
            }
            self.own_tell(m);
        }
    }

    pub(crate) fn own_token(&mut self, r: Result<&str, ErrorBody>) {
        self.own.token_asked = None;
        match r.map(serde_json::from_str::<IdentityResponse>) {
            Ok(Ok(t)) => {
                self.own.token = Some((t.identity_token, self.cx.now));
                self.own_greet();
            }
            Ok(Err(_)) => {}
            Err(e) => self.own.room.error = Some(e.message),
        }
    }

    /// After both hellos: this browser lets nobody in.
    fn own_tell(&mut self, m: MachineId) {
        let due = self
            .own
            .room
            .peers
            .get(&m)
            .is_some_and(|p| p.greeted && p.link.as_ref().is_some_and(|l| !l.told));
        if !due {
            return;
        }
        let msg = OwnMsg::Info {
            lets_you: OwnAccess::Off,
            workspaces: Vec::new(),
        };
        let sent = say(&mut self.own.room, &mut self.cx, &m, &msg);
        if let Some(l) = self.own.room.link(&m) {
            l.told = sent;
        }
    }

    fn own_msg(&mut self, m: MachineId, msg: OwnMsg) {
        let ready = self.own.room.link(&m).is_some();
        match (ready, msg) {
            (false, OwnMsg::Hello(h)) => self.own_hello(m, h),
            (true, OwnMsg::Info { lets_you, workspaces }) => {
                if workspaces.len() > MAX_OWN_WORKSPACES {
                    return self.own_close(m);
                }
                let workspaces: Vec<OwnWorkspace> =
                    workspaces.into_iter().filter(OwnWorkspace::is_clean).collect();
                let Some(l) = self.own.room.link(&m) else { return };
                l.lets_me = Some(lets_you);
                l.workspaces = workspaces.clone();
                let (name, via) = (l.name.clone(), l.via.take_if(|_| !lets_you.allowed()));
                if let Some(k) = self.own.known.iter_mut().find(|k| k.machine_id == m) {
                    k.workspaces = workspaces;
                    self.dirty = true;
                }
                self.end_via(m, via, &format!("{name} no longer lets this browser in"));
                self.computers_changed();
            }
            (true, OwnMsg::ToHost { conn, .. }) => {
                let msg = OwnMsg::CloseApp {
                    conn,
                    reason: "this is a browser: it runs nothing for other computers".into(),
                };
                say(&mut self.own.room, &mut self.cx, &m, &msg);
            }
            (true, OwnMsg::CloseHost { .. }) => {}
            (true, OwnMsg::ToApp { conn, more, data }) => self.via_piece(m, conn, more, data),
            (true, OwnMsg::CloseApp { conn, reason }) => {
                let via = self
                    .own
                    .room
                    .link(&m)
                    .and_then(|l| l.via.take_if(|v| v.conn == conn));
                self.end_via(m, via, &clip(&reason));
            }
            // Anything else breaks the protocol.
            _ => self.own_close(m),
        }
    }

    /// The relay's keys came: the hellos that waited for them.
    pub(crate) fn own_hellos(&mut self) {
        for (m, h) in std::mem::take(&mut self.own.hellos) {
            self.own_hello(m, h);
        }
    }

    fn own_hello(&mut self, m: MachineId, h: OwnHello) {
        if h.protocol != OWN_PROTOCOL {
            self.own.room.error = Some(format!(
                "{} speaks another version of the channel between your computers: update smurg there",
                clip(&h.name)
            ));
            return self.own_close(m);
        }
        if !is_clean_line(&h.name, 200) || h.name.is_empty() || !is_clean_line(&h.version, 64) {
            return self.own_close(m);
        }
        let kid = jwt_kid(&h.identity_token).ok().flatten();
        let Some(jwks) = self
            .jwks
            .as_ref()
            .filter(|j| kid.as_ref().is_none_or(|k| j.find(k).is_some()))
        else {
            // The relay's keys are not here yet, or it has new ones.
            self.own.hellos.retain(|(x, _)| *x != m);
            self.own.hellos.push((m, h));
            return self.want_jwks();
        };
        let user = &self.cx.account.user_id;
        let claims: Option<IdentityClaims> =
            jwt_verify_jwks(&h.identity_token, jwks, &own_audience(user), self.cx.now / 1000).ok();
        let shown = claims.is_some_and(|c| c.iss == self.relay && &c.sub == user && c.mk == m);
        if !shown {
            return self.own_close(m);
        }
        let Some(p) = self.own.room.peers.get_mut(&m) else {
            return;
        };
        p.chan.ready(MAX_OWN_MESSAGE);
        p.link = Some(Link {
            name: h.name.clone(),
            version: h.version,
            api: h.api,
            lets_me: None,
            workspaces: Vec::new(),
            told: false,
            via: None,
            next_conn: 1,
        });
        // Another browser of the account is no computer to show.
        if h.name != browser_name(&m) {
            let now = self.cx.now;
            match self.own.known.iter_mut().find(|k| k.machine_id == m) {
                Some(k) => {
                    k.name = h.name;
                    k.last_seen = now;
                }
                None => self.own.known.push(KnownComputer {
                    machine_id: m,
                    name: h.name,
                    first_seen: now,
                    last_seen: now,
                    workspaces: Vec::new(),
                }),
            }
            while self.own.known.len() > MAX_KNOWN {
                self.own.known.remove(0);
            }
            self.dirty = true;
        }
        self.own_tell(m);
        self.computers_changed();
    }

    // --- the local API of a computer ---------------------------------------------------------------------

    /// A request with `via`: handed to that computer, which answers it.
    pub(crate) fn own_request(&mut self, m: MachineId, req: Request) {
        let Request { id, op, .. } = req;
        let name = self
            .own
            .known
            .iter()
            .find(|k| k.machine_id == m)
            .map(|k| k.name.clone())
            .unwrap_or_else(|| m.to_string());
        let online = self.own.room.online;
        let refusal = match self.own.room.link(&m) {
            None if online => Some((ErrorCode::Unavailable, format!("{name} is not online now"))),
            None => Some((
                ErrorCode::Unavailable,
                "this browser is not connected to the relay yet".into(),
            )),
            Some(l) => match l.lets_me {
                Some(OwnAccess::Allowed) => None,
                Some(OwnAccess::Off) => Some((
                    ErrorCode::Forbidden,
                    format!(
                        "{name} lets no other computer in. On {name}: smurg settings --own-computers allow"
                    ),
                )),
                Some(_) => Some((
                    ErrorCode::Forbidden,
                    format!(
                        "{name} waits for your word before it lets this browser in. On {name}: smurg computers allow {}",
                        browser_name(&self.cx.me)
                    ),
                )),
                None => Some((
                    ErrorCode::Unavailable,
                    format!("{name} has not said yet whether it lets this browser in; try again in a moment"),
                )),
            },
        };
        if let Some((code, message)) = refusal {
            return self.via_error(m, id, err(code, message));
        }
        let line = Request {
            id: id.clone(),
            op,
            // The computer takes who asks from the channel, never from the line.
            auth: Auth::Owner { owner: String::new() },
            via: None,
        }
        .to_line();
        let (Ok(line), Some(l)) = (line, self.own.room.link(&m)) else {
            return self.via_error(m, id, err(ErrorCode::TooLarge, "the request is too large"));
        };
        let next = &mut l.next_conn;
        let via = l.via.get_or_insert_with(|| {
            let conn = *next;
            *next += 1;
            Via {
                conn,
                buf: Vec::new(),
                inflight: Vec::new(),
            }
        });
        via.inflight.push(id);
        let conn = via.conn;
        for (more, piece) in line_pieces(line.trim_end().as_bytes()) {
            let msg = OwnMsg::ToHost {
                conn,
                more,
                data: piece.to_vec(),
            };
            say(&mut self.own.room, &mut self.cx, &m, &msg);
        }
    }

    fn via_error(&mut self, m: MachineId, id: RequestId, e: ErrorBody) {
        let res = Response {
            id,
            ok: false,
            result: None,
            error: Some(e),
        };
        if let Ok(line) = res.to_line() {
            self.cx.line(tag_line(&line, &m));
        }
    }

    /// The connection on a computer is gone: what waits is answered, and the page is told.
    fn end_via(&mut self, m: MachineId, via: Option<Via>, reason: &str) {
        let Some(v) = via else { return };
        for id in v.inflight {
            self.via_error(m, id, err(ErrorCode::Unavailable, reason));
        }
        let ev = Event::Via(ViaEvent {
            machine: m,
            reason: reason.to_string(),
        });
        if let Ok(line) = ev.to_line() {
            self.cx.line(tag_line(&line, &m));
        }
    }

    /// `computer.leave`.
    pub(crate) fn own_leave(&mut self, m: &MachineId) {
        if let Some(v) = self.own.room.link(m).and_then(|l| l.via.take()) {
            let msg = OwnMsg::CloseHost { conn: v.conn };
            say(&mut self.own.room, &mut self.cx, m, &msg);
        }
    }

    fn via_piece(&mut self, m: MachineId, conn: u64, more: bool, data: Vec<u8>) {
        let Some(l) = self.own.room.link(&m) else { return };
        let Some(v) = l.via.as_mut().filter(|v| v.conn == conn) else {
            return;
        };
        let mut why = None;
        if v.buf.len() + data.len() > MAX_LINE_BYTES {
            why = Some("a line from that computer was too long");
        } else {
            v.buf.extend_from_slice(&data);
            if more {
                return;
            }
            let bytes = std::mem::take(&mut v.buf);
            match std::str::from_utf8(&bytes).ok().and_then(|t| remote_line(t, &m)) {
                None => why = Some("that computer sent a line that is no answer and no event"),
                // It answers only what it was asked, never a request for another machine.
                Some((_, Some(id))) if !v.inflight.contains(&id) => {
                    why = Some("that computer answered a request it was not asked")
                }
                Some((line, answered)) => {
                    if let Some(id) = answered {
                        v.inflight.retain(|x| *x != id);
                    }
                    self.cx.line(line);
                }
            }
        }
        if let Some(why) = why {
            let via = l.via.take();
            say(&mut self.own.room, &mut self.cx, &m, &OwnMsg::CloseHost { conn });
            self.end_via(m, via, why);
        }
    }
}
