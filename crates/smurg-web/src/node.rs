//! The node: what happens goes in ([`In`]), what to do comes out ([`Out`]).

use crate::chan::{ChanEv, Step};
use crate::join::Join;
use crate::member::Space;
use crate::own::Own;
use crate::room::RoomEv;
use serde::{Deserialize, Serialize};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::local::{Account, ErrorBody, Event, Op, Request, RequestId, Response, SubscribeParams};
use smurg_proto::noise::StaticKeypair;
use smurg_proto::own::OwnWorkspace;
use smurg_proto::relay::{Jwks, paths};
use smurg_proto::roster::browser_name;
use std::collections::BTreeMap;

/// What happened, for [`Node::input`].
#[derive(Debug, Clone)]
pub enum In {
    /// Time passed (the shell says so about twice a second).
    Tick,
    /// The browser is back online or the page came to the front: try everything again now.
    Wake,
    /// A request line of the page (section 11).
    Line(String),
    /// A socket of [`Out::Open`] was closed, or could not be opened.
    Closed {
        /// The socket.
        sock: u32,
    },
    /// A text message came.
    Text {
        /// The socket.
        sock: u32,
        /// The message.
        text: String,
    },
    /// A binary message came.
    Binary {
        /// The socket.
        sock: u32,
        /// The message.
        data: Vec<u8>,
    },
    /// The answer of an [`Out::Http`]; status 0 when there was none.
    Http {
        /// The request.
        id: u32,
        /// The HTTP status.
        status: u16,
        /// The body.
        body: String,
    },
}

/// What the shell does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// Open a WebSocket to the relay (`path` with its query).
    Open {
        /// Its number from here on.
        sock: u32,
        /// The path and query at the relay.
        path: String,
    },
    /// Close it; nothing of it comes in any more.
    Close {
        /// The socket.
        sock: u32,
    },
    /// Send a text message.
    Text {
        /// The socket.
        sock: u32,
        /// The message.
        text: String,
    },
    /// Send a binary message.
    Binary {
        /// The socket.
        sock: u32,
        /// The message.
        data: Vec<u8>,
    },
    /// Ask the relay over HTTP, with the browser's login.
    Http {
        /// The number the answer comes with.
        id: u32,
        /// `GET` or `POST`.
        method: &'static str,
        /// The path.
        path: String,
        /// The JSON body.
        body: Option<String>,
    },
    /// A response or event line for the page.
    Line(String),
    /// Keep this; [`Node::new`] gets it next time. It holds the browser's key.
    Save(String),
    /// The relay does not know this browser's login any more.
    LoggedOut,
    /// The same browser runs the interface in another tab: this one stopped.
    Replaced,
}

/// What a node needs to know from the start.
#[derive(Debug, Clone)]
pub struct Config {
    /// The relay's origin (`https://relay.smurg.ai`).
    pub relay: String,
    /// The account this browser is logged in as (`GET /api/me`); its `relay` is [`Config::relay`].
    pub account: Account,
}

/// What [`Out::Save`] holds.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    key: String,
    #[serde(default)]
    spaces: Vec<SavedSpace>,
    #[serde(default)]
    joins: Vec<SavedJoin>,
    #[serde(default)]
    computers: Vec<KnownComputer>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedSpace {
    pub id: WorkspaceId,
    pub verify_key: String,
    pub roster: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedJoin {
    pub link: String,
    pub since: u64,
    pub name: String,
}

/// A computer of the account, as it was seen last.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct KnownComputer {
    pub machine_id: MachineId,
    pub name: String,
    pub first_seen: u64,
    pub last_seen: u64,
    #[serde(default)]
    pub workspaces: Vec<OwnWorkspace>,
}

/// What every part needs.
pub(crate) struct Cx {
    pub now: u64,
    pub me: MachineId,
    pub keys: StaticKeypair,
    pub account: Account,
    pub out: Vec<Out>,
    next_sock: u32,
    next_http: u32,
    seed: u64,
    http: BTreeMap<u32, Ask>,
}

/// Why an HTTP request went out.
pub(crate) enum Ask {
    /// A code or workspace id of `join` or `join.start`.
    Code { rid: RequestId, start: bool },
    /// The identity token of a join.
    JoinToken(WorkspaceId),
    /// The identity token for the account's own room.
    OwnToken,
    /// The relay's keys.
    Jwks,
    /// Whether the relay still knows the login.
    Me,
}

impl Cx {
    pub(crate) fn sock_number(&mut self) -> u32 {
        self.next_sock += 1;
        self.next_sock
    }

    /// 75 % to 125 % of a wait, so that browsers do not come back all at once.
    pub(crate) fn jitter(&mut self, ms: u64) -> u64 {
        self.seed = self
            .seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ms * 3 / 4 + (ms / 2) * (self.seed >> 56) / 255
    }

    pub(crate) fn ask(&mut self, why: Ask, method: &'static str, path: String, body: Option<String>) {
        self.next_http += 1;
        let id = self.next_http;
        self.http.insert(id, why);
        self.out.push(Out::Http {
            id,
            method,
            path,
            body,
        });
    }

    pub(crate) fn post<T: Serialize>(&mut self, why: Ask, path: &str, body: &T) {
        let body = serde_json::to_string(body).unwrap_or_default();
        self.ask(why, "POST", path.to_string(), Some(body));
    }

    pub(crate) fn respond<T: Serialize>(&mut self, rid: RequestId, r: Result<T, ErrorBody>) {
        let r = r.and_then(|v| serde_json::to_value(v).map_err(|e| err(ErrorCode::Internal, e.to_string())));
        let res = match r {
            Ok(v) => Response {
                id: rid,
                ok: true,
                result: Some(v),
                error: None,
            },
            Err(e) => Response {
                id: rid,
                ok: false,
                result: None,
                error: Some(e),
            },
        };
        if let Ok(line) = res.to_line() {
            self.line(line);
        }
    }

    pub(crate) fn line(&mut self, line: String) {
        self.out.push(Out::Line(line.trim_end().to_string()));
    }
}

pub(crate) fn err(code: ErrorCode, message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        code,
        message: message.into(),
    }
}

/// The browser as a machine: see the crate's documentation.
pub struct Node {
    pub(crate) cx: Cx,
    pub(crate) relay: String,
    pub(crate) spaces: BTreeMap<WorkspaceId, Space>,
    pub(crate) joins: BTreeMap<WorkspaceId, Join>,
    pub(crate) own: Own,
    pub(crate) jwks: Option<Jwks>,
    pub(crate) jwks_asked: Option<u64>,
    me_asked: Option<u64>,
    subs: Vec<SubscribeParams>,
    saved: String,
    pub(crate) dirty: bool,
    replaced: bool,
}

impl Node {
    /// A node of `config.account` with what it kept ([`Out::Save`]), or a new browser without it. What
    /// was kept but cannot be read makes a new browser too (it asks to join again).
    pub fn new(config: Config, saved: Option<&str>, now: u64) -> smurg_proto::Result<Node> {
        let kept: Option<Saved> = saved.and_then(|s| serde_json::from_str(s).ok());
        let old_key = kept.as_ref().and_then(|k| {
            let key: [u8; 32] = hex::decode(&k.key).ok()?.try_into().ok()?;
            StaticKeypair::from_private(key).ok()
        });
        let (keys, kept) = match (old_key, kept) {
            (Some(k), Some(s)) => (k, s),
            _ => (StaticKeypair::generate()?, Saved::default()),
        };
        let me = keys.machine_id();
        let seed = keys
            .public
            .iter()
            .fold(now, |a, b| a.rotate_left(8) ^ u64::from(*b));
        let own = Own::new(&config.account, &keys, kept.computers);
        let mut n = Node {
            cx: Cx {
                now,
                me,
                keys,
                account: config.account,
                out: Vec::new(),
                next_sock: 0,
                next_http: 0,
                seed,
                http: BTreeMap::new(),
            },
            relay: config.relay.trim_end_matches('/').to_string(),
            spaces: BTreeMap::new(),
            joins: BTreeMap::new(),
            own,
            jwks: None,
            jwks_asked: None,
            me_asked: None,
            subs: Vec::new(),
            saved: String::new(),
            dirty: true,
            replaced: false,
        };
        for s in kept.spaces {
            if let Some(sp) = Space::load(&n.cx, &s) {
                n.spaces.insert(s.id, sp);
            }
        }
        for j in kept.joins {
            if let Some(j) = Join::load(&n.cx, &j) {
                n.joins.insert(j.invite.workspace_id, j);
            }
        }
        Ok(n)
    }

    /// The browser's machine id.
    pub fn machine_id(&self) -> MachineId {
        self.cx.me
    }

    /// The browser's name in a workspace.
    pub fn machine_name(&self) -> String {
        browser_name(&self.cx.me)
    }

    /// Takes what happened at `now` (ms since the epoch) and answers what to do, in order.
    pub fn input(&mut self, now: u64, input: In) -> Vec<Out> {
        self.cx.now = now;
        match input {
            In::Tick => self.tick(),
            In::Wake => {
                self.own.room.wake();
                self.spaces.values_mut().for_each(|s| s.room.wake());
                self.joins.values_mut().for_each(Join::wake);
                self.tick();
            }
            In::Line(l) => self.on_line(&l),
            In::Closed { sock } => self.on_closed(sock),
            In::Text { sock, text } => self.on_text(sock, &text),
            In::Binary { sock, data } => self.on_binary(sock, &data),
            In::Http { id, status, body } => self.on_http(id, status, &body),
        }
        if std::mem::take(&mut self.dirty) {
            self.save();
        }
        std::mem::take(&mut self.cx.out)
    }

    fn save(&mut self) {
        let s = Saved {
            key: hex::encode(self.cx.keys.private),
            spaces: self.spaces.values().filter_map(Space::to_save).collect(),
            joins: self.joins.values().filter_map(Join::to_save).collect(),
            computers: self.own.known.clone(),
        };
        if let Ok(text) = serde_json::to_string(&s)
            && text != self.saved
        {
            self.saved = text.clone();
            self.cx.out.push(Out::Save(text));
        }
    }

    /// Sends an event to the page when it subscribed to it.
    pub(crate) fn publish(&mut self, ev: Event) {
        let Some(topic) = ev.topic() else {
            return self.event(ev);
        };
        let of = match &ev {
            Event::Sessions(e) => Some(e.workspace),
            Event::Roster(e) => Some(e.workspace),
            Event::Presence(e) => Some(e.workspace),
            Event::Files(e) => Some(e.workspace),
            _ => None,
        };
        let wanted = self.subs.iter().any(|s| {
            s.topics.contains(&topic) && (s.workspace.is_none() || of.is_none() || s.workspace == of)
        });
        if wanted {
            self.event(ev);
        }
    }

    /// Sends an event to the page.
    pub(crate) fn event(&mut self, ev: Event) {
        if let Ok(l) = ev.to_line() {
            self.cx.line(l);
        }
    }

    fn tick(&mut self) {
        if self.replaced {
            return;
        }
        self.own_tick();
        let ids: Vec<WorkspaceId> = self.spaces.keys().copied().collect();
        for ws in ids {
            self.space_tick(ws);
        }
        let ids: Vec<WorkspaceId> = self.joins.keys().copied().collect();
        for ws in ids {
            self.join_tick(ws);
        }
    }

    fn on_line(&mut self, line: &str) {
        let req = match Request::from_line(line) {
            Ok(r) => r,
            Err(e) => {
                // A request that does not parse is answered when its id does.
                #[derive(Deserialize)]
                struct Id {
                    id: RequestId,
                }
                if let Ok(i) = serde_json::from_str::<Id>(line) {
                    let e = err(ErrorCode::BadRequest, e.to_string());
                    self.cx.respond::<()>(i.id, Err(e));
                }
                return;
            }
        };
        if let Op::Subscribe(p) = &req.op
            && req.via.is_none_or(|v| v == self.cx.me)
        {
            self.subs.push(p.clone());
            self.cx.respond(req.id, Ok(smurg_proto::local::Empty {}));
            return;
        }
        match req.via {
            Some(v) if v != self.cx.me => self.own_request(v, req),
            _ => self.op(req.id, req.op),
        }
    }

    fn on_text(&mut self, sock: u32, text: &str) {
        if self.own.room.is(sock) {
            let ev = self.own.room.text(&mut self.cx, text);
            match ev {
                Some(RoomEv::Online) => {
                    for p in self.own.room.peers.values_mut() {
                        p.chan.dial_now();
                    }
                    self.own_present();
                }
                Some(RoomEv::Came(m)) => {
                    self.own_dial(m);
                }
                Some(RoomEv::Gone(m)) => self.own_gone(m),
                Some(other) => self.room_trouble(other),
                None => {}
            }
            return;
        }
        if let Some(ws) = self.spaces.values().find(|s| s.room.is(sock)).map(|s| s.id) {
            let Some(s) = self.spaces.get_mut(&ws) else { return };
            match s.room.text(&mut self.cx, text) {
                Some(RoomEv::Online) => self.space_online(ws),
                Some(RoomEv::Came(m)) => self.space_came(ws, m),
                Some(RoomEv::Gone(m)) => self.space_peer_gone(ws, m),
                Some(other) => self.room_trouble(other),
                None => {}
            }
            return;
        }
        if let Some(ws) = self.join_of(sock) {
            let Some(j) = self.joins.get_mut(&ws) else { return };
            match j.room.text(&mut self.cx, text) {
                Some(RoomEv::Gone(m)) => self.join_gone(ws, m),
                Some(RoomEv::Online | RoomEv::Came(_)) => self.join_tick(ws),
                Some(other) => self.room_trouble(other),
                None => {}
            }
        }
    }

    fn join_of(&self, sock: u32) -> Option<WorkspaceId> {
        self.joins
            .iter()
            .find(|(_, j)| j.room.is(sock))
            .map(|(ws, _)| *ws)
    }

    fn on_binary(&mut self, sock: u32, data: &[u8]) {
        if self.own.room.is(sock) {
            if let Some((m, step)) = self.own.room.binary(&mut self.cx, data) {
                self.own_step(m, step);
            }
        } else if let Some(ws) = self.spaces.values().find(|s| s.room.is(sock)).map(|s| s.id) {
            let r = self
                .spaces
                .get_mut(&ws)
                .and_then(|s| s.room.binary(&mut self.cx, data));
            if let Some((m, step)) = r {
                self.space_step(ws, m, step);
            }
        } else if let Some(ws) = self.join_of(sock) {
            self.join_frame(ws, data);
        }
    }

    fn on_closed(&mut self, sock: u32) {
        let mut was_online = true;
        if self.own.room.is(sock) {
            was_online = self.own.room.online;
            self.own.room.closed(&mut self.cx);
            self.own_offline();
        } else if let Some(ws) = self.spaces.values().find(|s| s.room.is(sock)).map(|s| s.id) {
            if let Some(s) = self.spaces.get_mut(&ws) {
                was_online = s.room.online;
                s.room.closed(&mut self.cx);
            }
            self.space_offline(ws);
        } else if let Some(ws) = self.join_of(sock)
            && let Some(j) = self.joins.get_mut(&ws)
        {
            was_online = j.room.online;
            j.room.closed(&mut self.cx);
            j.offline();
        }
        // A browser does not say why a socket did not open; a login that ended is one reason.
        if !was_online {
            self.check_login();
        }
    }

    fn room_trouble(&mut self, ev: RoomEv) {
        match ev {
            RoomEv::Login => self.check_login(),
            RoomEv::Replaced if !self.replaced => {
                // One key is in a room once: the newer tab has it. Coming back would throw that tab out.
                self.replaced = true;
                self.own.room.stop(&mut self.cx);
                self.own_offline();
                let ids: Vec<WorkspaceId> = self.spaces.keys().copied().collect();
                for ws in ids {
                    if let Some(s) = self.spaces.get_mut(&ws) {
                        s.room.stop(&mut self.cx);
                    }
                    self.space_offline(ws);
                }
                for j in self.joins.values_mut() {
                    j.room.stop(&mut self.cx);
                }
                self.cx.out.push(Out::Replaced);
            }
            _ => {}
        }
    }

    fn check_login(&mut self) {
        if self.me_asked.is_some_and(|t| self.cx.now < t + 20_000) {
            return;
        }
        self.me_asked = Some(self.cx.now);
        self.cx.ask(Ask::Me, "GET", paths::ME.to_string(), None);
    }

    fn on_http(&mut self, id: u32, status: u16, body: &str) {
        let Some(why) = self.cx.http.remove(&id) else {
            return;
        };
        if status == 401 {
            self.cx.out.push(Out::LoggedOut);
        }
        let r = match status {
            200..=299 => Ok(body),
            0 => Err(err(ErrorCode::Unavailable, "the relay could not be reached")),
            _ => Err(serde_json::from_str::<smurg_proto::relay::HttpError>(body)
                .map(|e| err(e.error, smurg_proto::check::clip(&e.message)))
                .unwrap_or_else(|_| err(ErrorCode::Unavailable, format!("the relay answered {status}")))),
        };
        match why {
            Ask::Code { rid, start } => self.join_code_found(rid, start, r),
            Ask::JoinToken(ws) => self.join_token(ws, r),
            Ask::OwnToken => self.own_token(r),
            Ask::Jwks => {
                if let Ok(Ok(j)) = r.map(serde_json::from_str::<Jwks>) {
                    self.jwks = Some(j);
                    self.own_hellos();
                }
            }
            Ask::Me => {}
        }
    }

    /// Asks for the relay's keys, at most every ten seconds.
    pub(crate) fn want_jwks(&mut self) {
        if self.jwks_asked.is_some_and(|t| self.cx.now < t + 10_000) {
            return;
        }
        self.jwks_asked = Some(self.cx.now);
        self.cx.ask(Ask::Jwks, "GET", paths::JWKS.to_string(), None);
    }
}

/// The events of a step, for the loops that act on each.
pub(crate) fn evs(step: Step) -> Vec<ChanEv> {
    step.evs
}
