//! The computers of one account (section 6a).
//!
//! While logged in, this computer sits in its account's room at the relay (`/ws/own`): the relay
//! admits only sockets of that account there. With every other computer in the room it keeps one
//! Noise channel (made like a workspace's channel, with [`WorkspaceId::own_room`] as the room id).
//! Each side first shows an identity token of the relay for its key, so "this key is a computer of my
//! account" rests on the relay's signature and not on the room alone.
//!
//! What the channel is for: the app (or a request with `via`) on one computer drives the local API of
//! another. The asking side opens a numbered connection and sends request lines; the serving side
//! runs them like lines from its own socket, as the owner ([`Peer::Own`]), and sends every response
//! and event line back. Whether a computer serves another is its owner's decision: the setting
//! [`OwnPolicy`] and, per computer, `computers.json` ([`Decision`]).
//!
//! Queues are bounded everywhere. A connection that is too slow is closed and says so; the channel
//! and the other connections stay.

use crate::api::{Conn, respond};
use crate::error::{ApiError, ApiResult};
use crate::net::{self, WsError};
use crate::peers::{Bucket, clip};
use crate::room::{self, ACTOR_QUEUE, End, MAX_BACKOFF};
use crate::server::{Inbound, Peer, serve_conn};
use crate::state::{Computers, Decision, KnownComputer, json_bytes};
use crate::{Daemon, lock, util};
use serde::Deserialize;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::local::{
    Auth, ComputerView, ComputersEvent, ComputersResult, Event, LOCAL_API, MAX_LINE_BYTES, OwnPolicy,
    Request, RequestId, ViaEvent,
};
use smurg_proto::noise::{Channel, Handshake, MAX_NOISE_MESSAGE, Side};
use smurg_proto::own::{
    MAX_OWN_CONNECTIONS, MAX_OWN_MESSAGE, MAX_OWN_WORKSPACES, OWN_PROTOCOL, OwnAccess, OwnHello, OwnMsg,
    OwnWorkspace, line_pieces,
};
use smurg_proto::peer::Wire;
use smurg_proto::relay::{
    BYE_ACCOUNT_FULL, BYE_GOING_AWAY, BYE_MACHINE_TAKEN, BYE_REPLACED, BYE_ROOM_FULL, BYE_UNAUTHORIZED,
    IdentityClaims, IdentityResponse, OwnIdentityRequest, RelayMsg, decode_frame, encode_frame, own_audience,
    own_ws_path, paths,
};
use smurg_proto::types::is_clean_line;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

/// The largest frame payload an actor looks at: the kind byte and one Noise message.
const MAX_WIRE_PAYLOAD: usize = 1 + 16 + MAX_NOISE_MESSAGE;
/// A hello is small: nothing larger is read before it was checked.
const MAX_PRE_HELLO_MESSAGE: usize = 16 * 1024;
/// Messages queued to one computer.
const OUT_QUEUE: usize = 64;
/// Request lines queued for one connection another computer opened here.
const HOST_IN_QUEUE: usize = 256;
/// Response and event lines queued from one such connection.
const HOST_OUT_QUEUE: usize = 1024;
/// A handshake (or the hello after it) must finish within this.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest wait between two dials.
const MAX_DIAL_BACKOFF: Duration = Duration::from_secs(30);
/// How long a request line may wait for room in the queue to the other computer.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an identity token of this computer is used again (the relay makes it for 300 s).
const TOKEN_REUSE: Duration = Duration::from_secs(120);
/// How long a relay without rooms for an account's own computers is left alone.
const OLD_RELAY_WAIT: Duration = Duration::from_secs(3600);
/// The most computers `computers.json` keeps.
const MAX_KNOWN: usize = 64;
/// The most requests of one connection that wait for an answer from another computer.
const MAX_INFLIGHT: usize = 1024;

/// The account's room and what this computer knows about the account's other computers.
pub(crate) struct Own {
    ctl: Mutex<Option<OwnCtl>>,
    known: Mutex<Computers>,
    /// `computers.json` could not be read at the start and was set aside.
    damaged: AtomicBool,
    /// This computer's identity token for the room: the relay and the account it is for, the token,
    /// and when it was made.
    token: tokio::sync::Mutex<Option<(String, UserId, String, Instant)>>,
}

impl Default for Own {
    fn default() -> Self {
        Own::new(Computers::default(), false)
    }
}

impl Own {
    fn new(known: Computers, damaged: bool) -> Self {
        Own {
            ctl: Mutex::new(None),
            known: Mutex::new(known),
            damaged: AtomicBool::new(damaged),
            token: tokio::sync::Mutex::new(None),
        }
    }

    /// What the start read from `computers.json`, and whether the file was damaged and set aside.
    pub(crate) fn set_loaded(&self, known: Computers, damaged: bool) {
        *lock(&self.known) = known;
        self.damaged.store(damaged, Ordering::Relaxed);
    }
}

struct OwnCtl {
    shared: Arc<OwnShared>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

/// The account's room as the rest of the daemon sees it.
pub(crate) struct OwnShared {
    /// The room's id in the admission proof and the Noise prologue.
    pub room: WorkspaceId,
    /// The account.
    pub user: UserId,
    inner: Mutex<OwnInner>,
    /// Counts the changes of the setting, the decisions and this computer's workspaces. Every actor
    /// watches it: unlike a message in an actor's queue, it cannot be lost when the queue is full.
    changed: watch::Sender<u64>,
}

#[derive(Default)]
struct OwnInner {
    /// The socket is up and `hello` was received.
    online: bool,
    /// The other computers in the room, as the relay reports them.
    present: BTreeSet<MachineId>,
    /// The computers with a channel whose hello was checked.
    peers: HashMap<MachineId, Arc<OwnHandle>>,
    /// The channel actors (one per other computer in the room).
    actors: HashMap<MachineId, mpsc::Sender<OwnIn>>,
    /// The last problem, for the status view.
    last_error: Option<String>,
}

impl OwnShared {
    fn inner(&self) -> std::sync::MutexGuard<'_, OwnInner> {
        lock(&self.inner)
    }
}

/// What the room task (or the daemon) tells an actor.
pub(crate) enum OwnIn {
    /// A frame payload from the computer.
    Frame(Vec<u8>),
    /// Try to have a channel now.
    Dial,
    /// The relay could not deliver a frame to the computer.
    Unreachable,
}

/// An established channel to another computer of the account.
pub(crate) struct OwnHandle {
    pub machine: MachineId,
    /// Its name, version and local API number, from its hello.
    pub name: String,
    pub version: String,
    pub api: u32,
    /// Messages to seal and send, in order.
    out: mpsc::Sender<OwnMsg>,
    /// What it lets this computer do, and its workspaces: its last `Info`.
    info: Mutex<(Option<OwnAccess>, Vec<OwnWorkspace>)>,
    /// The connections this computer has open on it, by their number.
    links: Mutex<HashMap<u64, Link>>,
    next_conn: AtomicU64,
}

/// A connection this computer opened on another one, for one of its own local API connections.
struct Link {
    /// The local API connection's outgoing lines.
    to_app: mpsc::Sender<String>,
    /// The pieces of the line that is arriving.
    buf: Vec<u8>,
    /// The requests sent that have no response yet.
    inflight: Vec<RequestId>,
}

impl OwnHandle {
    /// Ends a connection this computer opened: forgets it and tells the other computer. Its requests
    /// without an answer yet are answered `unavailable` (the client asked for the end, or is gone).
    fn close_link(&self, conn: u64) {
        let Some(l) = lock(&self.links).remove(&conn) else {
            return;
        };
        for id in l.inflight {
            let line = respond(
                id,
                Err(ApiError::unavailable(
                    "the connection to that computer was closed",
                )),
            );
            let _ = l.to_app.try_send(tag_line(&line, &self.machine));
        }
        let msg = OwnMsg::CloseHost { conn };
        if let Err(mpsc::error::TrySendError::Full(msg)) = self.out.try_send(msg)
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let out = self.out.clone();
            rt.spawn(async move {
                let _ = out.send(msg).await;
            });
        }
    }

    /// Ends every connection this computer has open on the other one, telling each local API
    /// connection why and answering its open requests.
    fn fail_links(&self, reason: &str) {
        let links: Vec<Link> = lock(&self.links).drain().map(|(_, l)| l).collect();
        for l in links {
            end_link(&self.machine, l, reason);
        }
    }
}

/// Tells the local API connection behind a link that it is gone: `unavailable` for every open
/// request, then the `via` event.
fn end_link(machine: &MachineId, l: Link, reason: &str) {
    let mut lines: Vec<String> = l
        .inflight
        .into_iter()
        .map(|id| {
            tag_line(
                &respond(id, Err(ApiError::unavailable(reason.to_string()))),
                machine,
            )
        })
        .collect();
    let ev = Event::Via(ViaEvent {
        machine: *machine,
        reason: reason.to_string(),
    });
    if let Ok(line) = ev.to_line() {
        lines.push(tag_line(&line, machine));
    }
    let mut lines = lines.into_iter();
    while let Some(line) = lines.next() {
        match l.to_app.try_send(line) {
            Ok(()) => {}
            // The connection is gone: nobody is left to tell.
            Err(mpsc::error::TrySendError::Closed(_)) => return,
            // Its queue is full (that may be why the link ends): the last lines wait for room. Without
            // them the client would go on as if what it subscribed to there still came.
            Err(mpsc::error::TrySendError::Full(line)) => {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let to_app = l.to_app.clone();
                    rt.spawn(async move {
                        if to_app.send(line).await.is_err() {
                            return;
                        }
                        for line in lines {
                            if to_app.send(line).await.is_err() {
                                return;
                            }
                        }
                    });
                }
                return;
            }
        }
    }
}

/// A line from another computer's local API, marked with that computer: `{"via":"<machine id>",…`.
fn tag_line(line: &str, machine: &MachineId) -> String {
    let body = line.trim_end_matches(['\n', '\r']);
    match body.strip_prefix('{') {
        Some(rest) if rest.trim_start() != "}" => format!("{{\"via\":\"{machine}\",{rest}\n"),
        _ => format!("{{\"via\":\"{machine}\"}}\n"),
    }
}

/// A line that another computer's local API sent, made fit for a client of this daemon: `None`
/// unless it is one JSON object that is an event (it has `event`) or a response (it has an `id`).
/// The line is written anew from what was parsed, so it is one line whatever bytes came (a line
/// break inside it would otherwise reach the client as a second line, one that does not say where
/// it is from), and `via` is that computer whatever the line said. With it: the id of a response
/// line (none for an event line), which the caller holds against the requests it sent there.
fn remote_line(line: &str, machine: &MachineId) -> Option<(String, Option<RequestId>)> {
    let mut obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(line).ok()?;
    obj.insert("via".to_string(), serde_json::Value::String(machine.to_string()));
    let id = match obj.contains_key("event") {
        true => None,
        false => Some(RequestId::deserialize(obj.get("id")?).ok()?),
    };
    let mut out = serde_json::to_string(&obj).ok()?;
    out.push('\n');
    Some((out, id))
}

/// Which computer the full list forgets for a new one: one that waits before one that is let in,
/// one without a channel now before one with, the one not seen for the longest first. Never a
/// blocked one: a block holds until its owner lifts it.
fn forget_index(list: &[KnownComputer], online: &BTreeSet<MachineId>) -> Option<usize> {
    list.iter()
        .enumerate()
        .filter(|(_, c)| c.decision != Decision::Blocked)
        .min_by_key(|(_, c)| {
            (
                c.decision != Decision::Waiting,
                online.contains(&c.machine_id),
                c.last_seen,
            )
        })
        .map(|(i, _)| i)
}

/// A connection of the local API's server that reaches another computer of the account.
pub(crate) struct ViaLink {
    conn: u64,
    handle: Weak<OwnHandle>,
}

impl ViaLink {
    /// Ends the connection on the other computer.
    pub(crate) fn close(&self) {
        if let Some(h) = self.handle.upgrade() {
            h.close_link(self.conn);
        }
    }
}

/// The ops another computer of the account may not ask for: stopping this daemon, this computer's
/// login, and what only a process on this computer can mean. `workspace.remove` is not one: it
/// changes smurg's own state of a workspace, as `machine.remove` and `member.remove` do, and a
/// let-in computer could run it from a shell here anyway.
pub(crate) fn remote_refuses(op: &smurg_proto::local::Op) -> bool {
    use smurg_proto::local::Op;
    matches!(
        op,
        Op::Stop(_)
            | Op::LoginStart(_)
            | Op::LoginWait(_)
            | Op::LoginCancel(_)
            | Op::LoginDev(_)
            | Op::LoginLogout(_)
            | Op::Hook(_)
            | Op::SessionRegister(_)
            | Op::SessionMe(_)
            | Op::SessionLeave(_)
            | Op::SessionWait(_)
    )
}

/// What this computer lets a computer do, from the setting and the decision about it.
fn access_of(policy: OwnPolicy, decision: Option<Decision>) -> OwnAccess {
    match (policy, decision) {
        (OwnPolicy::Off, _) => OwnAccess::Off,
        (_, Some(Decision::Blocked)) => OwnAccess::Blocked,
        // `allow` lets every computer of the account in that is not blocked.
        (OwnPolicy::Allow, _) => OwnAccess::Allowed,
        (OwnPolicy::Ask, Some(Decision::Allowed)) => OwnAccess::Allowed,
        (OwnPolicy::Ask, _) => OwnAccess::Waiting,
    }
}

/// The fingerprint of a computer's key, as the people compare it: the hex of the first 8 bytes of
/// the machine id, in groups of four.
pub(crate) fn fingerprint(machine: &MachineId) -> String {
    let hex = machine.to_string();
    let head: Vec<&str> = (0..4).filter_map(|i| hex.get(i * 4..i * 4 + 4)).collect();
    head.join("-")
}

impl Daemon {
    // --- the room ------------------------------------------------------------------------------------

    /// Starts the account's room (when logged in and not running yet for this account).
    pub(crate) fn start_own(self: &Arc<Self>) {
        let Some(creds) = self.state().credentials.clone() else {
            return;
        };
        let user = creds.account.user_id.clone();
        let mut ctl = lock(&self.net.own.ctl);
        if let Some(c) = ctl.as_ref()
            && !c.task.is_finished()
            && c.shared.user == user
        {
            return;
        }
        // The room of another account (or one that ended) goes first, with its channels: from here on
        // none of its computers is served (`own_channel_is_up`), whatever the list below says.
        if let Some(old) = ctl.take() {
            let _ = old.stop.send(true);
            let mut i = old.shared.inner();
            i.actors.clear();
            i.peers.clear();
            i.online = false;
        }
        {
            // A list that was written for another account is not this account's.
            let mut known = lock(&self.net.own.known);
            if known.user.as_ref() != Some(&user) {
                *known = Computers {
                    user: Some(user.clone()),
                    computers: Vec::new(),
                };
                self.persist.write(self.paths.computers(), json_bytes(&*known));
            }
        }
        let shared = Arc::new(OwnShared {
            room: WorkspaceId::own_room(&user),
            user,
            inner: Mutex::new(OwnInner::default()),
            changed: watch::channel(0).0,
        });
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(own_loop(self.clone(), shared.clone(), stop_rx));
        *ctl = Some(OwnCtl { shared, stop, task });
    }

    /// Stops the account's room: closes its socket and every channel (logout, shutdown).
    pub(crate) fn stop_own(&self) {
        let Some(c) = lock(&self.net.own.ctl).take() else {
            return;
        };
        let _ = c.stop.send(true);
        {
            let mut i = c.shared.inner();
            i.actors.clear();
            i.peers.clear();
            i.online = false;
        }
        self.computers_changed();
    }

    fn own_shared(&self) -> Option<Arc<OwnShared>> {
        lock(&self.net.own.ctl).as_ref().map(|c| c.shared.clone())
    }

    /// The established channel to a computer of the account.
    fn own_peer(&self, m: &MachineId) -> Option<Arc<OwnHandle>> {
        self.own_shared().and_then(|s| s.inner().peers.get(m).cloned())
    }

    /// True while a channel to `m` is up whose hello was checked, in the room of the account this
    /// computer is logged in to now. Only such a computer is served: a request that was still queued
    /// when its channel closed, or when the login ended or changed, is not.
    pub(crate) fn own_channel_is_up(&self, m: &MachineId) -> bool {
        let Some(s) = self.own_shared() else {
            return false;
        };
        let logged_in = self
            .state()
            .credentials
            .as_ref()
            .is_some_and(|c| c.account.user_id == s.user);
        logged_in && s.inner().peers.contains_key(m)
    }

    /// The setting, a decision or this computer's workspaces changed: every channel says what is new
    /// and closes what is no longer let in.
    pub(crate) fn own_changed(&self) {
        if let Some(s) = self.own_shared() {
            s.changed.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    // --- decisions -----------------------------------------------------------------------------------

    /// What this computer lets the computer `m` do now.
    pub(crate) fn own_access(&self, m: &MachineId) -> OwnAccess {
        let decision = lock(&self.net.own.known)
            .computers
            .iter()
            .find(|c| c.machine_id == *m)
            .map(|c| c.decision);
        access_of(self.settings().own_computers, decision)
    }

    /// A channel to `m` came up and its hello was checked: remembers the computer (a new one is let
    /// in or waits, as the setting says) and answers what it may do here.
    fn own_meet(&self, m: &MachineId, key: &[u8; 32], name: &str) -> OwnAccess {
        let policy = self.settings().own_computers;
        let now = util::now_ms();
        // Before the list is locked: the computers with a channel now.
        let online: BTreeSet<MachineId> = self
            .own_shared()
            .map(|s| s.inner().peers.keys().copied().collect())
            .unwrap_or_default();
        let mut forgot = false;
        let mut known = lock(&self.net.own.known);
        match known.computers.iter_mut().find(|c| c.machine_id == *m) {
            Some(c) => {
                c.name = name.to_string();
                c.last_seen = now;
                // Let in under `allow`: it stays let in when the setting becomes `ask` later.
                if policy == OwnPolicy::Allow && c.decision == Decision::Waiting {
                    c.decision = Decision::Allowed;
                }
            }
            None => {
                if known.computers.len() >= MAX_KNOWN {
                    match forget_index(&known.computers, &online) {
                        Some(i) => {
                            known.computers.remove(i);
                            forgot = true;
                        }
                        // Every one is blocked, and a block is never forgotten: the new computer is not
                        // remembered. It gets what the setting gives a computer nothing was decided about.
                        None => return access_of(policy, None),
                    }
                }
                known.computers.push(KnownComputer {
                    machine_id: *m,
                    key: hex::encode(key),
                    name: name.to_string(),
                    // With the setting `off` nothing is decided: the computer waits when the setting
                    // becomes `ask`, and is let in when it becomes `allow`, as a new one would be.
                    decision: match policy {
                        OwnPolicy::Allow => Decision::Allowed,
                        OwnPolicy::Ask | OwnPolicy::Off => Decision::Waiting,
                    },
                    first_seen: now,
                    last_seen: now,
                });
            }
        }
        let decision = known
            .computers
            .iter()
            .find(|c| c.machine_id == *m)
            .map(|c| c.decision);
        self.persist.write(self.paths.computers(), json_bytes(&*known));
        drop(known);
        if forgot {
            // The forgotten computer may have a channel: it says anew what it may do here.
            self.own_changed();
        }
        access_of(policy, decision)
    }

    /// A channel to `m` closed: the list says when the computer was last there.
    fn own_seen(&self, m: &MachineId) {
        let mut known = lock(&self.net.own.known);
        if let Some(c) = known.computers.iter_mut().find(|c| c.machine_id == *m) {
            c.last_seen = util::now_ms();
            self.persist.write(self.paths.computers(), json_bytes(&*known));
        }
    }

    /// `computer.allow` and `computer.block`.
    pub(crate) fn computer_decide(&self, m: &MachineId, decision: Decision) -> ApiResult<ComputersResult> {
        {
            let mut known = lock(&self.net.own.known);
            let c = known
                .computers
                .iter_mut()
                .find(|c| c.machine_id == *m)
                .ok_or_else(|| {
                    ApiError::not_found(format!(
                        "this computer has not met a computer {m} of your account (smurg computers lists them)"
                    ))
                })?;
            c.decision = decision;
            self.persist.write(self.paths.computers(), json_bytes(&*known));
        }
        self.own_changed();
        self.computers_changed();
        Ok(ComputersResult {
            computers: self.computers_view(),
        })
    }

    /// The other computers of the account, for `status`.
    pub(crate) fn computers_view(&self) -> Vec<ComputerView> {
        let policy = self.settings().own_computers;
        let peers: HashMap<MachineId, Arc<OwnHandle>> = self
            .own_shared()
            .map(|s| s.inner().peers.clone())
            .unwrap_or_default();
        let known = lock(&self.net.own.known);
        known
            .computers
            .iter()
            .map(|c| {
                let h = peers.get(&c.machine_id);
                let (lets_you, workspaces) = h.map(|h| lock(&h.info).clone()).unwrap_or((None, Vec::new()));
                ComputerView {
                    machine_id: c.machine_id,
                    name: h.map(|h| h.name.clone()).unwrap_or_else(|| c.name.clone()),
                    online: h.is_some(),
                    access: access_of(policy, Some(c.decision)),
                    lets_you,
                    fingerprint: fingerprint(&c.machine_id),
                    version: h.map(|h| h.version.clone()),
                    api: h.map(|h| h.api),
                    first_seen: c.first_seen,
                    last_seen: c.last_seen,
                    workspaces,
                }
            })
            .collect()
    }

    /// Whether this computer is in the account's room, and why not when the relay or the login is
    /// the reason.
    pub(crate) fn own_room_state(&self) -> (bool, Option<String>) {
        match self.own_shared() {
            Some(s) => {
                let i = s.inner();
                (i.online, if i.online { None } else { i.last_error.clone() })
            }
            None => (false, None),
        }
    }

    /// Tells the subscribers what `status` now says about the account's other computers.
    pub(crate) fn computers_changed(&self) {
        let (online, error) = self.own_room_state();
        self.publish(Event::Computers(ComputersEvent {
            computers: self.computers_view(),
            online,
            error,
        }));
    }

    /// The line for `status.problems` when `computers.json` was damaged.
    pub(crate) fn own_problem(&self) -> Option<String> {
        self.net.own.damaged.load(Ordering::Relaxed).then(|| {
            "computers.json was damaged and set aside: this computer no longer knows which computers of your account it let in or blocked. Computers it meets now wait for your word (smurg computers allow <name>); to let every computer of your account in again: smurg settings --own-computers allow"
                .to_string()
        })
    }

    /// This computer's workspaces, as it tells the account's other computers.
    fn own_workspaces(&self) -> Vec<OwnWorkspace> {
        self.state()
            .workspaces
            .values()
            .take(MAX_OWN_WORKSPACES)
            .map(|w| OwnWorkspace {
                id: w.meta.id,
                name: w.meta.name.clone(),
                folder: w.meta.folder.to_string_lossy().into_owned(),
            })
            .filter(OwnWorkspace::is_clean)
            .collect()
    }

    /// An identity token of the relay for this computer's key in the account's room.
    async fn own_identity_token(&self, user: &UserId) -> ApiResult<String> {
        let (c, o) = self.credentials()?;
        if &c.account.user_id != user {
            return Err(ApiError::new(ErrorCode::NotLoggedIn, "the login changed"));
        }
        let mut cache = self.net.own.token.lock().await;
        if let Some((origin, u, t, at)) = cache.as_ref()
            && origin == &o.origin
            && u == user
            && at.elapsed() < TOKEN_REUSE
        {
            return Ok(t.clone());
        }
        let r: IdentityResponse = net::post_json(
            &o,
            paths::OWN_IDENTITY,
            Some(&c.session_token),
            &OwnIdentityRequest {
                machine_id: self.machine_id(),
            },
        )
        .await?;
        *cache = Some((
            o.origin.clone(),
            user.clone(),
            r.identity_token.clone(),
            Instant::now(),
        ));
        Ok(r.identity_token)
    }

    /// Checks the identity token of a hello: signed by the relay this computer is logged in at, for
    /// this account's room, this account and the key of the channel.
    async fn own_check_token(&self, user: &UserId, peer: &MachineId, token: &str) -> ApiResult<()> {
        let (c, o) = self.credentials()?;
        if &c.account.user_id != user {
            return Err(ApiError::new(ErrorCode::NotLoggedIn, "the login changed"));
        }
        let claims: IdentityClaims = self.verify_relay_token(&o, token, &own_audience(user)).await?;
        if claims.iss != o.origin {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token's issuer is not this relay",
            ));
        }
        if &claims.sub != user {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token is for another account",
            ));
        }
        if &claims.mk != peer {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the token is for another machine",
            ));
        }
        Ok(())
    }

    // --- the asking side -----------------------------------------------------------------------------

    /// A request with `via`: checks the owner's auth here, then hands the request to that computer
    /// on this connection's link to it. The response comes back by itself.
    pub(crate) async fn via(self: &Arc<Self>, conn: &mut Conn, req: Request) -> Option<String> {
        let Request { id, op, auth, via } = req;
        let Some(machine) = via else {
            return Some(respond(id, Err(ApiError::internal("no via"))));
        };
        if let Peer::Own(_) = conn.peer {
            return Some(respond(
                id,
                Err(ApiError::bad(
                    "a request that came from another computer is not handed on to a third",
                )),
            ));
        }
        if let Err(e) = self.authorize_owner(conn, &auth, &op).await {
            return Some(respond(id, Err(e)));
        }
        if machine == self.machine_id() {
            return self
                .dispatch(
                    conn,
                    Request {
                        id,
                        op,
                        auth,
                        via: None,
                    },
                )
                .await;
        }
        let h = match self.via_target(&machine) {
            Ok(h) => h,
            Err(e) => return Some(respond(id, Err(e))),
        };
        // A computer of an older smurg ignores `agent` and would start a Claude Code (section 7b).
        if let smurg_proto::local::Op::SessionStart(p) = &op
            && p.kind == smurg_proto::types::SessionKind::Claude
            && p.agent
                .is_some_and(|a| a != smurg_proto::types::AgentKind::Claude)
            && h.api < smurg_proto::local::API_AGENTS
        {
            return Some(respond(
                id,
                Err(ApiError::bad(format!(
                    "{} runs smurg {}, which starts only Claude Code: update smurg there to start {} on it",
                    h.name,
                    h.version,
                    smurg_proto::types::AgentKind::or_claude(p.agent).label()
                ))),
            ));
        }
        let number = match conn.links.get(&machine) {
            Some(l)
                if l.handle.upgrade().is_some_and(|x| Arc::ptr_eq(&x, &h))
                    && lock(&h.links).contains_key(&l.conn) =>
            {
                l.conn
            }
            _ => {
                let mut links = lock(&h.links);
                if links.len() >= MAX_OWN_CONNECTIONS {
                    return Some(respond(
                        id,
                        Err(ApiError::unavailable(format!(
                            "this computer has too many connections open on {}",
                            h.name
                        ))),
                    ));
                }
                let number = h.next_conn.fetch_add(1, Ordering::Relaxed);
                links.insert(
                    number,
                    Link {
                        to_app: conn.out.clone(),
                        buf: Vec::new(),
                        inflight: Vec::new(),
                    },
                );
                conn.links.insert(
                    machine,
                    ViaLink {
                        conn: number,
                        handle: Arc::downgrade(&h),
                    },
                );
                number
            }
        };
        // The other computer takes the auth from the channel, never from the line.
        let line = match (Request {
            id: id.clone(),
            op,
            auth: Auth::Owner { owner: String::new() },
            via: None,
        })
        .to_line()
        {
            Ok(l) => l,
            Err(e) => return Some(respond(id, Err(ApiError::internal(e.to_string())))),
        };
        {
            let mut links = lock(&h.links);
            if let Some(l) = links.get_mut(&number) {
                if l.inflight.len() >= MAX_INFLIGHT {
                    drop(links);
                    return Some(tag_line(
                        &respond(
                            id,
                            Err(ApiError::unavailable(format!(
                                "{MAX_INFLIGHT} requests of this connection wait for an answer from {}",
                                h.name
                            ))),
                        ),
                        &machine,
                    ));
                }
                l.inflight.push(id.clone());
            }
        }
        let bytes = line.trim_end_matches('\n').as_bytes();
        for (more, piece) in line_pieces(bytes) {
            let msg = OwnMsg::ToHost {
                conn: number,
                more,
                data: piece.to_vec(),
            };
            let sent = tokio::time::timeout(SEND_TIMEOUT, h.out.send(msg)).await;
            if !matches!(sent, Ok(Ok(()))) {
                // A line that went out in part cannot be taken back: the connection ends.
                if let Some(mut l) = lock(&h.links).remove(&number) {
                    l.inflight.retain(|x| x != &id);
                    end_link(&machine, l, "the channel to that computer is busy or closed");
                }
                conn.links.remove(&machine);
                return Some(tag_line(
                    &respond(
                        id,
                        Err(ApiError::unavailable(format!(
                            "the channel to {} is busy or closed",
                            h.name
                        ))),
                    ),
                    &machine,
                ));
            }
        }
        None
    }

    /// The channel for a `via` request, or why that computer cannot be asked.
    fn via_target(&self, machine: &MachineId) -> ApiResult<Arc<OwnHandle>> {
        let known = lock(&self.net.own.known)
            .computers
            .iter()
            .find(|c| c.machine_id == *machine)
            .cloned();
        let name = known
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| machine.to_string());
        if known.as_ref().is_some_and(|c| c.decision == Decision::Blocked) {
            return Err(ApiError::forbidden(format!(
                "you blocked {name} on this computer; to use it again: smurg computers allow {name}"
            )));
        }
        let Some(h) = self.own_peer(machine) else {
            if self.state().credentials.is_none() {
                return Err(ApiError::new(
                    ErrorCode::NotLoggedIn,
                    "this computer is not logged in at a relay: run `smurg login`",
                ));
            }
            let (online, why) = self.own_room_state();
            return Err(ApiError::unavailable(match (online, why, known.is_some()) {
                (false, Some(why), _) => format!("this computer cannot reach your other computers: {why}"),
                (false, None, _) => "this computer is not connected to the relay yet".to_string(),
                (true, _, true) => format!("{name} is not online now"),
                (true, _, false) => format!("no computer {name} of your account is online"),
            }));
        };
        let me = self.machine_name();
        let lets_me = lock(&h.info).0;
        match lets_me {
            Some(OwnAccess::Allowed) => Ok(h),
            Some(OwnAccess::Waiting) => Err(ApiError::forbidden(format!(
                "{name} waits for your word before it lets this computer in. On {name}: smurg computers allow {me}"
            ))),
            Some(OwnAccess::Blocked) => Err(ApiError::forbidden(format!(
                "{name} has blocked this computer. On {name}: smurg computers allow {me}"
            ))),
            Some(OwnAccess::Off) => Err(ApiError::forbidden(format!(
                "{name} lets no other computer in. On {name}: smurg settings --own-computers allow"
            ))),
            None => Err(ApiError::unavailable(format!(
                "{name} has not said yet whether it lets this computer in; try again in a moment"
            ))),
        }
    }
}

// --- the room socket -----------------------------------------------------------------------------------

async fn own_loop(d: Arc<Daemon>, shared: Arc<OwnShared>, mut stop: watch::Receiver<bool>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if *stop.borrow() {
            break;
        }
        let Some(creds) = d.state().credentials.clone() else {
            break;
        };
        if creds.account.user_id != shared.user {
            break;
        }
        let origin = match net::parse_origin(&creds.account.relay) {
            Ok(o) => o,
            Err(e) => {
                shared.inner().last_error = Some(e.message);
                break;
            }
        };
        let mut wait = backoff;
        let path = own_ws_path(&d.keypair().public, None);
        match room::open_socket(&d, &origin, &path, &shared.room, &creds.session_token).await {
            Ok(sock) => {
                let started = Instant::now();
                let me = d.machine_id();
                let end = room::pump_socket(
                    sock,
                    &mut stop,
                    |wtx, msg| on_control(&d, &shared, wtx, me, msg),
                    |wtx, b| route_frame(&d, &shared, wtx, me, b),
                    || shared.inner().actors.clear(),
                )
                .await;
                went_offline(&d, &shared);
                if started.elapsed() > Duration::from_secs(30) {
                    backoff = Duration::from_secs(1);
                }
                match end {
                    End::Stop => break,
                    End::Unauthorized(m) => {
                        shared.inner().last_error = Some(m);
                        break;
                    }
                    End::Retry(min) => wait = backoff.max(min),
                }
            }
            Err(WsError::Refused {
                status: 401, message, ..
            }) => {
                shared.inner().last_error =
                    Some(format!("the relay refused the login ({message}): log in again"));
                break;
            }
            // `own` is no workspace id: a relay that does not know these rooms answers 404.
            Err(WsError::Refused { status: 404, .. }) => {
                shared.inner().last_error = Some(
                    "this relay has no room for an account's own computers (it runs an older smurg)".into(),
                );
                wait = OLD_RELAY_WAIT;
            }
            Err(WsError::Refused { status, message, .. }) => {
                shared.inner().last_error = Some(format!("the relay refused the room ({status}): {message}"));
            }
            Err(WsError::Other(m)) => shared.inner().last_error = Some(m),
        }
        // The reason is in `status` while this computer waits.
        d.computers_changed();
        tokio::select! {
            _ = tokio::time::sleep(room::jitter(wait)) => {}
            _ = stop.changed() => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    went_offline(&d, &shared);
}

fn went_offline(d: &Arc<Daemon>, shared: &Arc<OwnShared>) {
    let was = {
        let mut i = shared.inner();
        let was = i.online;
        i.online = false;
        i.present.clear();
        i.actors.clear();
        was
    };
    if was {
        d.computers_changed();
    }
}

fn on_control(
    d: &Arc<Daemon>,
    shared: &Arc<OwnShared>,
    wtx: &mpsc::Sender<Message>,
    me: MachineId,
    msg: RelayMsg,
) -> Option<End> {
    match msg {
        RelayMsg::Hello { peers, .. } => {
            let present: BTreeSet<MachineId> = peers
                .into_iter()
                // The relay admits only this account here; a socket it names otherwise is not met.
                .filter(|p| p.machine != me && p.user == shared.user)
                .map(|p| p.machine)
                .collect();
            {
                let mut i = shared.inner();
                i.online = true;
                i.last_error = None;
                i.present = present.clone();
            }
            d.computers_changed();
            for m in present {
                if let Some(a) = ensure_actor(d, shared, wtx, m) {
                    let _ = a.try_send(OwnIn::Dial);
                }
            }
        }
        RelayMsg::PeerOnline { machine, user, .. } => {
            if machine != me && user == shared.user {
                shared.inner().present.insert(machine);
                if let Some(a) = ensure_actor(d, shared, wtx, machine) {
                    let _ = a.try_send(OwnIn::Dial);
                }
            }
        }
        RelayMsg::PeerOffline { machine } => {
            let mut i = shared.inner();
            i.present.remove(&machine);
            // Dropping the sender ends the actor, which tears the channel down.
            i.actors.remove(&machine);
        }
        RelayMsg::Unreachable { machine } => {
            let a = shared.inner().actors.get(&machine).cloned();
            if let Some(a) = a {
                let _ = a.try_send(OwnIn::Unreachable);
            }
        }
        RelayMsg::Pong | RelayMsg::Challenge { .. } => {}
        RelayMsg::Bye { code, reason } => {
            let note = format!("the relay closed the room of your computers ({code}: {reason})");
            shared.inner().last_error = Some(match code {
                BYE_ACCOUNT_FULL | BYE_ROOM_FULL => {
                    format!("{note}: too many computers of this account are connected at once")
                }
                _ => note.clone(),
            });
            return Some(match code {
                BYE_UNAUTHORIZED if reason.contains("admission") => End::Retry(Duration::from_secs(60)),
                BYE_UNAUTHORIZED => End::Unauthorized(format!("{note}: log in again")),
                BYE_REPLACED => End::Retry(Duration::from_secs(30)),
                BYE_MACHINE_TAKEN | BYE_ROOM_FULL | BYE_ACCOUNT_FULL => End::Retry(Duration::from_secs(60)),
                BYE_GOING_AWAY => End::Retry(Duration::from_secs(1)),
                _ => End::Retry(Duration::from_secs(5)),
            });
        }
    }
    None
}

fn ensure_actor(
    d: &Arc<Daemon>,
    shared: &Arc<OwnShared>,
    wtx: &mpsc::Sender<Message>,
    m: MachineId,
) -> Option<mpsc::Sender<OwnIn>> {
    let mut i = shared.inner();
    // Only a computer the relay named in this room gets an actor.
    if !i.present.contains(&m) {
        return None;
    }
    if let Some(a) = i.actors.get(&m)
        && !a.is_closed()
    {
        return Some(a.clone());
    }
    if i.actors.len() >= smurg_proto::relay::MAX_MACHINES_PER_ROOM {
        return None;
    }
    let (tx, rx) = mpsc::channel(ACTOR_QUEUE);
    i.actors.insert(m, tx.clone());
    tokio::spawn(run_actor(d.clone(), shared.clone(), m, wtx.clone(), rx));
    Some(tx)
}

fn route_frame(
    d: &Arc<Daemon>,
    shared: &Arc<OwnShared>,
    wtx: &mpsc::Sender<Message>,
    me: MachineId,
    b: &[u8],
) {
    let Ok((src, payload)) = decode_frame(b) else {
        return;
    };
    if src == me || payload.len() > MAX_WIRE_PAYLOAD {
        return;
    }
    let Some(a) = ensure_actor(d, shared, wtx, src) else {
        return;
    };
    if a.try_send(OwnIn::Frame(payload.to_vec())).is_err() {
        // Too slow (or gone): drop the actor and with it the channel. A new frame starts over.
        let mut i = shared.inner();
        if i.actors.get(&src).is_some_and(|x| x.same_channel(&a)) {
            i.actors.remove(&src);
        }
    }
}

// --- the channel actor ---------------------------------------------------------------------------------

enum Chan {
    Idle,
    Hs {
        hs: Box<Handshake>,
        deadline: Instant,
    },
    Up {
        ch: Box<Channel>,
        key: [u8; 32],
        /// The other side's hello was checked.
        ready: bool,
        deadline: Option<Instant>,
    },
}

/// A connection the other computer opened here.
struct Incoming {
    /// Request lines for [`serve_conn`]; dropping it ends the connection.
    tx: mpsc::Sender<Inbound>,
    /// The pieces of the line that is arriving.
    buf: Vec<u8>,
    /// This connection among all the actor ever served: its task says this number when it ends, so
    /// the end of an earlier connection is not taken for the end of a later one with the same `conn`.
    serial: u64,
}

struct Actor {
    d: Arc<Daemon>,
    shared: Arc<OwnShared>,
    me: MachineId,
    peer: MachineId,
    wtx: mpsc::Sender<Message>,
    /// Where the task of a connection the other computer opened here says that it ended by itself.
    /// Not the actor's inbox: the actor ends when the room drops that, and must not hold it open.
    done: mpsc::Sender<u64>,
    chan: Chan,
    handle: Option<Arc<OwnHandle>>,
    out_rx: Option<mpsc::Receiver<OwnMsg>>,
    incoming: HashMap<u64, Incoming>,
    /// The last `Info` sent.
    told: Option<(OwnAccess, Vec<OwnWorkspace>)>,
    backoff: Duration,
    next_dial: Instant,
    hs_budget: Bucket,
    /// Refusals and closes sent for connections that do not exist: a burst, then a few per second.
    stray_budget: Bucket,
    last_stray_close: Instant,
    /// Changes of the other computer's `Info` told to the subscribers at once: a burst, then one a
    /// second; `info_due` is when a change that had to wait is told.
    info_budget: Bucket,
    info_due: Option<Instant>,
    /// Numbers the connections the other computer opened here, for [`Actor::host_done`].
    next_serial: u64,
}

async fn run_actor(
    d: Arc<Daemon>,
    shared: Arc<OwnShared>,
    peer: MachineId,
    wtx: mpsc::Sender<Message>,
    mut rx: mpsc::Receiver<OwnIn>,
) {
    let (done, mut done_rx) = mpsc::channel::<u64>(MAX_OWN_CONNECTIONS * 2);
    let mut changed = shared.changed.subscribe();
    let mut a = Actor {
        me: d.machine_id(),
        d,
        shared,
        peer,
        wtx,
        done,
        chan: Chan::Idle,
        handle: None,
        out_rx: None,
        incoming: HashMap::new(),
        told: None,
        backoff: Duration::from_secs(1),
        next_dial: Instant::now(),
        hs_budget: Bucket::new(6.0, 0.5),
        stray_budget: Bucket::new(32.0, 4.0),
        last_stray_close: Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now),
        info_budget: Bucket::new(16.0, 1.0),
        info_due: None,
        next_serial: 0,
    };
    loop {
        let timer = a.next_timer();
        tokio::select! {
            m = rx.recv() => match m {
                None => break,
                Some(OwnIn::Frame(p)) => a.on_frame(&p).await,
                Some(OwnIn::Dial) => {
                    if matches!(a.chan, Chan::Idle) {
                        a.next_dial = Instant::now();
                    }
                }
                Some(OwnIn::Unreachable) => {
                    if !matches!(a.chan, Chan::Idle) {
                        a.teardown(false).await;
                    }
                }
            },
            Ok(()) = changed.changed() => a.tell().await,
            Some(serial) = done_rx.recv() => a.host_done(serial).await,
            m = recv_out(&mut a.out_rx) => match m {
                Some(msg) => {
                    a.seal_and_send(&msg).await;
                }
                None => a.out_rx = None,
            },
            _ = tokio::time::sleep_until(timer.into()) => a.on_timer().await,
        }
    }
    a.teardown(false).await;
}

async fn recv_out(rx: &mut Option<mpsc::Receiver<OwnMsg>>) -> Option<OwnMsg> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

impl Actor {
    /// A computer this one blocked is not asked for a channel; it may still ask for one, and is told
    /// that it is blocked.
    fn should_dial(&self) -> bool {
        self.d.own_access(&self.peer) != OwnAccess::Blocked
    }

    fn next_timer(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(3600);
        let chan = match &self.chan {
            Chan::Idle if self.should_dial() => self.next_dial,
            Chan::Idle => far,
            Chan::Hs { deadline, .. } => *deadline,
            Chan::Up { deadline, .. } => deadline.unwrap_or(far),
        };
        self.info_due.map_or(chan, |t| t.min(chan))
    }

    async fn on_timer(&mut self) {
        let now = Instant::now();
        if self.info_due.is_some_and(|t| now >= t) {
            self.info_due = None;
            self.d.computers_changed();
        }
        match &self.chan {
            Chan::Idle => {
                if self.should_dial() && now >= self.next_dial {
                    self.dial().await;
                }
            }
            Chan::Hs { deadline, .. } if now >= *deadline => self.teardown(true).await,
            Chan::Up {
                deadline: Some(t), ..
            } if now >= *t => self.teardown(true).await,
            _ => {}
        }
    }

    fn schedule_redial(&mut self) {
        self.next_dial = Instant::now() + self.backoff;
        self.backoff = (self.backoff * 2).min(MAX_DIAL_BACKOFF);
    }

    async fn send_wire(&self, w: Wire<'_>) -> bool {
        match encode_frame(&self.peer, &w.encode()) {
            Ok(f) => self.wtx.send(Message::Binary(f.into())).await.is_ok(),
            Err(_) => false,
        }
    }

    async fn dial(&mut self) {
        self.schedule_redial();
        if Side::between(&self.me, &self.peer) == Side::Responder {
            // The lower machine id starts the handshake; ask it to.
            self.send_wire(Wire::Connect).await;
            return;
        }
        let Ok(mut hs) = Handshake::initiator(self.d.keypair(), &self.shared.room) else {
            return;
        };
        let Ok(m1) = hs.write_message() else { return };
        self.chan = Chan::Hs {
            hs: Box::new(hs),
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
        };
        self.send_wire(Wire::HandshakeStart(&m1)).await;
    }

    async fn on_frame(&mut self, payload: &[u8]) {
        let Ok(w) = Wire::decode(payload) else {
            self.teardown(true).await;
            return;
        };
        match w {
            Wire::HandshakeStart(m) => {
                // Only the lower machine id starts a handshake; a burst of starts is ignored.
                if Side::between(&self.me, &self.peer) != Side::Responder || !self.hs_budget.take() {
                    return;
                }
                self.teardown(false).await;
                let Ok(mut hs) = Handshake::responder(self.d.keypair(), &self.shared.room) else {
                    return;
                };
                if hs.read_message(m).is_err() {
                    self.send_wire(Wire::Close).await;
                    return;
                }
                let Ok(m2) = hs.write_message() else { return };
                self.chan = Chan::Hs {
                    hs: Box::new(hs),
                    deadline: Instant::now() + HANDSHAKE_TIMEOUT,
                };
                self.send_wire(Wire::Handshake(&m2)).await;
            }
            // Nobody joins a room of own computers.
            Wire::JoinStart { .. } => {
                self.send_wire(Wire::Close).await;
            }
            Wire::Handshake(m) => self.continue_handshake(m).await,
            Wire::Record(r) => self.on_record(r).await,
            Wire::Close => {
                if !matches!(self.chan, Chan::Idle) {
                    self.teardown(false).await;
                    self.schedule_redial();
                }
            }
            Wire::Connect => {
                if Side::between(&self.me, &self.peer) == Side::Initiator
                    && !matches!(self.chan, Chan::Hs { .. })
                    && self.hs_budget.take()
                {
                    self.teardown(false).await;
                    self.backoff = Duration::from_secs(1);
                    self.dial().await;
                }
            }
        }
    }

    async fn continue_handshake(&mut self, m: &[u8]) {
        let (ok, reply, finished) = match &mut self.chan {
            Chan::Hs { hs, .. } => {
                if hs.read_message(m).is_err() {
                    (false, None, false)
                } else {
                    let reply = if hs.is_my_turn() {
                        Some(hs.write_message().map_err(|_| ()))
                    } else {
                        None
                    };
                    (true, reply, hs.is_finished())
                }
            }
            _ => return,
        };
        if !ok {
            self.teardown(true).await;
            self.schedule_redial();
            return;
        }
        match reply {
            Some(Err(())) => {
                self.teardown(true).await;
                return;
            }
            Some(Ok(m3)) => {
                self.send_wire(Wire::Handshake(&m3)).await;
            }
            None => {}
        }
        if !finished {
            return;
        }
        let Chan::Hs { hs, .. } = std::mem::replace(&mut self.chan, Chan::Idle) else {
            return;
        };
        match hs.into_channel() {
            Ok(ch) => self.on_up(ch).await,
            Err(_) => self.teardown(true).await,
        }
    }

    /// The handshake finished: check the key, then send this computer's hello.
    async fn on_up(&mut self, mut ch: Channel) {
        let key = ch.remote_static();
        // The relay says which machine sent the frames; the key must be that machine's.
        if MachineId::from_noise_key(&key) != self.peer {
            self.teardown(true).await;
            return;
        }
        ch.set_max_message(MAX_PRE_HELLO_MESSAGE);
        self.chan = Chan::Up {
            ch: Box::new(ch),
            key,
            ready: false,
            deadline: Some(Instant::now() + HANDSHAKE_TIMEOUT * 2),
        };
        let token = match self.d.own_identity_token(&self.shared.user).await {
            Ok(t) => t,
            Err(e) => {
                self.shared.inner().last_error = Some(format!(
                    "the relay gave no identity token for this computer: {}",
                    e.message
                ));
                self.teardown(true).await;
                return;
            }
        };
        let hello = OwnMsg::Hello(OwnHello {
            protocol: OWN_PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_string(),
            api: LOCAL_API,
            name: self.d.machine_name().to_string(),
            identity_token: token,
        });
        if !self.seal_and_send(&hello).await {
            self.teardown(true).await;
        }
    }

    async fn seal_and_send(&mut self, msg: &OwnMsg) -> bool {
        let Chan::Up { ch, .. } = &mut self.chan else {
            return false;
        };
        let Ok(bytes) = msg.encode() else {
            return false;
        };
        let Ok(records) = ch.seal(&bytes) else {
            return false;
        };
        for r in &records {
            if !self.send_wire(Wire::Record(r)).await {
                return false;
            }
        }
        true
    }

    async fn on_record(&mut self, r: &[u8]) {
        let Chan::Up { ch, .. } = &mut self.chan else {
            // A record without a channel: the other side thinks one is up. Say it is not (at most
            // once a second).
            if self.last_stray_close.elapsed() >= Duration::from_secs(1) {
                self.last_stray_close = Instant::now();
                self.send_wire(Wire::Close).await;
            }
            return;
        };
        let msg = match ch.open(r) {
            Ok(None) => return,
            Ok(Some(bytes)) => match OwnMsg::decode(&bytes) {
                Ok(m) => m,
                Err(_) => {
                    self.teardown(true).await;
                    return;
                }
            },
            Err(_) => {
                self.teardown(true).await;
                return;
            }
        };
        let (ready, key) = match &self.chan {
            Chan::Up { ready, key, .. } => (*ready, *key),
            _ => return,
        };
        match (ready, msg) {
            (false, OwnMsg::Hello(h)) => self.on_hello(h, key).await,
            (true, OwnMsg::Info { lets_you, workspaces }) => {
                if workspaces.len() > MAX_OWN_WORKSPACES {
                    self.teardown(true).await;
                    return;
                }
                if let Some(h) = &self.handle {
                    let new = (
                        Some(lets_you),
                        workspaces
                            .into_iter()
                            .filter(OwnWorkspace::is_clean)
                            .collect::<Vec<_>>(),
                    );
                    let changed = {
                        let mut info = lock(&h.info);
                        let changed = *info != new;
                        *info = new;
                        changed
                    };
                    if !lets_you.allowed() {
                        h.fail_links(&format!("{} no longer lets this computer in", h.name));
                    }
                    // The newest state is always kept; the subscribers are told of a change at once
                    // while the budget lasts, and else within a second (a computer that sends `Info`
                    // after `Info` does not make this one publish as fast).
                    if changed {
                        if self.info_budget.take() {
                            self.info_due = None;
                            self.d.computers_changed();
                        } else if self.info_due.is_none() {
                            self.info_due = Some(Instant::now() + Duration::from_secs(1));
                        }
                    }
                }
            }
            (true, OwnMsg::ToHost { conn, more, data }) => self.host_line(conn, more, data).await,
            (true, OwnMsg::ToApp { conn, more, data }) => self.app_line(conn, more, data).await,
            (true, OwnMsg::CloseHost { conn }) => {
                // Dropping the entry ends the connection's server.
                self.incoming.remove(&conn);
            }
            (true, OwnMsg::CloseApp { conn, reason }) => {
                if let Some(h) = &self.handle
                    && let Some(l) = lock(&h.links).remove(&conn)
                {
                    end_link(&self.peer, l, &clip(&reason));
                }
            }
            // Anything else breaks the protocol.
            _ => self.teardown(true).await,
        }
    }

    async fn on_hello(&mut self, h: OwnHello, key: [u8; 32]) {
        if h.protocol != OWN_PROTOCOL {
            let note = format!(
                "the computer {} speaks another version of the channel between your computers ({}, this one {OWN_PROTOCOL}): update smurg on both",
                self.peer, h.protocol
            );
            eprintln!("smurg daemon: {note}");
            self.shared.inner().last_error = Some(note);
            self.teardown(true).await;
            return;
        }
        if !is_clean_line(&h.name, 200) || h.name.is_empty() || !is_clean_line(&h.version, 64) {
            self.teardown(true).await;
            return;
        }
        if let Err(e) = self
            .d
            .own_check_token(&self.shared.user, &self.peer, &h.identity_token)
            .await
        {
            eprintln!(
                "smurg daemon: the computer {} did not show that it belongs to this account: {}",
                self.peer, e.message
            );
            self.teardown(true).await;
            return;
        }
        self.d.own_meet(&self.peer, &key, &h.name);
        if let Chan::Up {
            ch, ready, deadline, ..
        } = &mut self.chan
        {
            ch.set_max_message(MAX_OWN_MESSAGE);
            *ready = true;
            *deadline = None;
        }
        let (out, out_rx) = mpsc::channel(OUT_QUEUE);
        let handle = Arc::new(OwnHandle {
            machine: self.peer,
            name: h.name,
            version: h.version,
            api: h.api,
            out,
            info: Mutex::new((None, Vec::new())),
            links: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
        });
        self.backoff = Duration::from_secs(1);
        self.out_rx = Some(out_rx);
        self.shared.inner().peers.insert(self.peer, handle.clone());
        self.handle = Some(handle);
        self.told = None;
        self.d.computers_changed();
        self.tell().await;
    }

    /// Says what this computer lets the other one do and which workspaces it has, when that is not
    /// what was said last; closes what the other one has open here when it is no longer let in.
    async fn tell(&mut self) {
        if self.handle.is_none() {
            return;
        }
        let access = self.d.own_access(&self.peer);
        let workspaces = if access.allowed() {
            self.d.own_workspaces()
        } else {
            Vec::new()
        };
        if !access.allowed() {
            self.refuse_all(access).await;
        }
        if access == OwnAccess::Blocked
            && let Some(h) = &self.handle
        {
            // Blocked here: this computer does not use it either (`via_target` refuses new requests).
            h.fail_links(&format!("you blocked {} on this computer", h.name));
        }
        let now = (access, workspaces);
        if self.told.as_ref() == Some(&now) {
            return;
        }
        let msg = OwnMsg::Info {
            lets_you: now.0,
            workspaces: now.1.clone(),
        };
        if self.seal_and_send(&msg).await {
            self.told = Some(now);
        }
    }

    // --- serving the other computer --------------------------------------------------------------------

    fn refusal(&self, access: OwnAccess) -> String {
        let me = self.d.machine_name();
        match access {
            OwnAccess::Allowed => String::new(),
            OwnAccess::Waiting => {
                format!("{me} waits for its owner's word before it lets this computer in")
            }
            OwnAccess::Blocked => format!("{me} has blocked this computer"),
            OwnAccess::Off => format!("{me} lets no other computer in"),
        }
    }

    async fn refuse_all(&mut self, access: OwnAccess) {
        let reason = self.refusal(access);
        let conns: Vec<u64> = self.incoming.drain().map(|(c, _)| c).collect();
        for conn in conns {
            let msg = OwnMsg::CloseApp {
                conn,
                reason: reason.clone(),
            };
            self.seal_and_send(&msg).await;
        }
    }

    async fn close_app(&mut self, conn: u64, reason: &str) {
        self.incoming.remove(&conn);
        if self.stray_budget.take() {
            let msg = OwnMsg::CloseApp {
                conn,
                reason: reason.to_string(),
            };
            self.seal_and_send(&msg).await;
        }
    }

    async fn host_line(&mut self, conn: u64, more: bool, data: Vec<u8>) {
        let access = self.d.own_access(&self.peer);
        if !access.allowed() {
            let reason = self.refusal(access);
            self.close_app(conn, &reason).await;
            return;
        }
        if !self.incoming.contains_key(&conn) {
            if self.incoming.len() >= MAX_OWN_CONNECTIONS {
                self.close_app(conn, "too many connections from this computer are open")
                    .await;
                return;
            }
            let Some(h) = &self.handle else { return };
            let (in_tx, in_rx) = mpsc::channel::<Inbound>(HOST_IN_QUEUE);
            let (out_tx, mut out_rx) = mpsc::channel::<String>(HOST_OUT_QUEUE);
            let d = self.d.clone();
            let peer = self.peer;
            let out = h.out.clone();
            let done = self.done.clone();
            self.next_serial += 1;
            let serial = self.next_serial;
            tokio::spawn(async move {
                let serve = tokio::spawn(serve_conn(d, in_rx, out_tx, Peer::Own(peer)));
                'lines: while let Some(line) = out_rx.recv().await {
                    let bytes = line.trim_end_matches('\n').as_bytes();
                    for (more, piece) in line_pieces(bytes) {
                        let msg = OwnMsg::ToApp {
                            conn,
                            more,
                            data: piece.to_vec(),
                        };
                        if out.send(msg).await.is_err() {
                            break 'lines;
                        }
                    }
                }
                // The channel is gone, or the server ended. It ends by itself when its requests end
                // (the actor drops them); nothing more is read from it.
                drop(out_rx);
                let _ = serve.await;
                let _ = done.send(serial).await;
            });
            self.incoming.insert(
                conn,
                Incoming {
                    tx: in_tx,
                    buf: Vec::new(),
                    serial,
                },
            );
        }
        let Some(i) = self.incoming.get_mut(&conn) else {
            return;
        };
        if i.buf.len() + data.len() > MAX_LINE_BYTES {
            // The server answers `too_large` and ends; its task then says so (`host_done`).
            let _ = i.tx.try_send(Inbound::TooLong);
            i.buf.clear();
            return;
        }
        i.buf.extend_from_slice(&data);
        if more {
            return;
        }
        let line = String::from_utf8_lossy(&std::mem::take(&mut i.buf)).into_owned();
        if i.tx.try_send(Inbound::Line(line)).is_err() {
            self.close_app(conn, "requests came faster than this computer answers them")
                .await;
        }
    }

    /// A connection the other computer opened here ended by itself (the daemon stops, a line was too
    /// long): tell the other side, unless it closed the connection itself.
    async fn host_done(&mut self, serial: u64) {
        let conn = self
            .incoming
            .iter()
            .find(|(_, i)| i.serial == serial)
            .map(|(c, _)| *c);
        if let Some(conn) = conn {
            let me = self.d.machine_name();
            let reason = if *self.d.shutdown_rx().borrow() {
                format!("the smurg daemon on {me} stopped")
            } else {
                format!("{me} closed the connection")
            };
            self.close_app(conn, &reason).await;
        }
    }

    // --- lines from the other computer's local API ---------------------------------------------------

    async fn app_line(&mut self, conn: u64, more: bool, data: Vec<u8>) {
        let Some(h) = self.handle.clone() else { return };
        // What to send after the lock is released.
        let mut close = false;
        let known = {
            let mut links = lock(&h.links);
            match links.get_mut(&conn) {
                None => false,
                Some(l) => {
                    if l.buf.len() + data.len() > MAX_LINE_BYTES {
                        if let Some(l) = links.remove(&conn) {
                            end_link(&self.peer, l, "a line from that computer was too long");
                        }
                        close = true;
                    } else {
                        l.buf.extend_from_slice(&data);
                        if !more {
                            let bytes = std::mem::take(&mut l.buf);
                            let line = std::str::from_utf8(&bytes)
                                .ok()
                                .and_then(|t| remote_line(t, &self.peer));
                            // A local API connection that does not read is not waited for (the channel
                            // serves others too): its link ends, and it is told once it reads again.
                            let why = match line {
                                None => Some("that computer sent a line that is no answer and no event"),
                                // The client matches a response by its id alone, and the other computer
                                // has seen ids of this client: it answers only what it was asked, never
                                // a request the client has open with this daemon or a third computer.
                                Some((_, Some(id))) if !l.inflight.contains(&id) => {
                                    Some("that computer answered a request it was not asked")
                                }
                                Some((line, answered)) => match l.to_app.try_send(line) {
                                    Ok(()) => {
                                        if let Some(id) = answered {
                                            l.inflight.retain(|x| x != &id);
                                        }
                                        None
                                    }
                                    Err(_) => Some("this connection read too slowly what that computer sent"),
                                },
                            };
                            if let Some(why) = why {
                                if let Some(l) = links.remove(&conn) {
                                    end_link(&self.peer, l, why);
                                }
                                close = true;
                            }
                        }
                    }
                    true
                }
            }
        };
        // A line for a connection that is gone here: the other side still serves it. Say so, but not
        // for every line of a long answer.
        if (close || !known) && self.stray_budget.take() {
            self.seal_and_send(&OwnMsg::CloseHost { conn }).await;
        }
    }

    async fn teardown(&mut self, send_close: bool) {
        let was = !matches!(self.chan, Chan::Idle);
        self.chan = Chan::Idle;
        self.out_rx = None;
        self.told = None;
        self.info_due = None;
        let handle = self.handle.take();
        if let Some(h) = &handle {
            // Out of the served computers first: a request still queued for one of the servers below
            // is refused from here on (`own_channel_is_up`).
            let mut i = self.shared.inner();
            if i.peers.get(&self.peer).is_some_and(|p| Arc::ptr_eq(p, h)) {
                i.peers.remove(&self.peer);
            }
        }
        // The servers of the other computer's connections end with their request queues.
        self.incoming.clear();
        if let Some(h) = handle {
            h.fail_links(&format!("the channel to {} closed", h.name));
            self.d.own_seen(&self.peer);
            self.d.computers_changed();
        }
        if send_close && was {
            self.send_wire(Wire::Close).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn machine(n: u8) -> MachineId {
        MachineId::from_noise_key(&[n; 32])
    }

    #[test]
    fn the_setting_and_the_decision_give_the_access() {
        use Decision::*;
        use OwnPolicy::*;
        for (policy, decision, want) in [
            (Allow, None, OwnAccess::Allowed),
            (Allow, Some(Allowed), OwnAccess::Allowed),
            (Allow, Some(Waiting), OwnAccess::Allowed),
            (Allow, Some(Blocked), OwnAccess::Blocked),
            (Ask, None, OwnAccess::Waiting),
            (Ask, Some(Allowed), OwnAccess::Allowed),
            (Ask, Some(Waiting), OwnAccess::Waiting),
            (Ask, Some(Blocked), OwnAccess::Blocked),
            (Off, None, OwnAccess::Off),
            (Off, Some(Allowed), OwnAccess::Off),
            (Off, Some(Blocked), OwnAccess::Off),
        ] {
            assert_eq!(access_of(policy, decision), want, "{policy:?} {decision:?}");
        }
    }

    #[test]
    fn a_line_is_marked_with_its_computer() {
        let m = machine(1);
        let tagged = tag_line("{\"id\":7,\"ok\":true,\"result\":{}}\n", &m);
        assert_eq!(
            tagged,
            format!("{{\"via\":\"{m}\",\"id\":7,\"ok\":true,\"result\":{{}}}}\n")
        );
        let v: serde_json::Value = serde_json::from_str(&tagged).unwrap();
        assert_eq!(v["via"], m.to_string());
        assert_eq!(v["id"], 7);
        // An event keeps its name and data.
        let v: serde_json::Value =
            serde_json::from_str(&tag_line("{\"event\":\"inbox\",\"data\":{\"items\":[]}}", &m)).unwrap();
        assert_eq!(
            (v["via"].as_str(), v["event"].as_str()),
            (Some(m.to_string().as_str()), Some("inbox"))
        );
        // Whatever is no object stays valid JSON and carries nothing of the other computer's.
        for odd in ["", "{}", "{ }", "[1]", "nonsense"] {
            let v: serde_json::Value = serde_json::from_str(&tag_line(odd, &m)).unwrap();
            assert_eq!(v, serde_json::json!({ "via": m.to_string() }), "{odd:?}");
        }
    }

    #[test]
    fn a_line_from_another_computer_is_written_anew() {
        let m = machine(1);
        let via = serde_json::Value::String(m.to_string());
        // A response: marked, and its id found.
        let (line, id) = remote_line("{\"id\":\"a-1\",\"ok\":true,\"result\":{}}", &m).unwrap();
        assert_eq!(id, Some(RequestId::Str("a-1".into())));
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            (&v["via"], &v["id"], &v["ok"]),
            (&via, &"a-1".into(), &true.into())
        );
        let (_, id) = remote_line(
            "{\"id\":3,\"ok\":false,\"error\":{\"code\":\"x\",\"message\":\"y\"}}",
            &m,
        )
        .unwrap();
        assert_eq!(id, Some(RequestId::Num(3)));
        // An event has no response id, whatever it carries.
        for ev in [
            "{\"event\":\"inbox\",\"data\":{\"id\":3}}",
            "{\"id\":3,\"event\":\"inbox\",\"data\":{}}",
        ] {
            let (line, id) = remote_line(ev, &m).unwrap();
            assert_eq!(id, None, "{ev}");
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!((&v["via"], v["event"].as_str()), (&via, Some("inbox")));
        }
        // What the line says about `via` does not count: not another computer, not "none" at its end.
        let other = machine(2);
        for claim in [
            format!("{{\"via\":\"{other}\",\"id\":1,\"ok\":true}}"),
            "{\"id\":1,\"ok\":true,\"via\":null}".to_string(),
            format!("{{\"id\":1,\"via\":\"{m}\",\"ok\":true,\"via\":null}}"),
        ] {
            let (line, _) = remote_line(&claim, &m).unwrap();
            assert_eq!(line.matches("\"via\"").count(), 1, "{line}");
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["via"], via, "{claim}");
        }
        // A second line hidden in the first, by a line break between or inside: one line comes out, or
        // none. A client never reads a line of the other computer's that does not say where it is from.
        let hidden = "{\"id\":1,\"ok\":true}\n{\"event\":\"inbox\",\"data\":{\"items\":[]}}";
        assert!(remote_line(hidden, &m).is_none());
        let (line, _) = remote_line("{\"id\":1,\n\"ok\":true,\r\n\"result\":{\"a\":\n1}}", &m).unwrap();
        assert!(
            line.ends_with('\n') && !line.trim_end_matches('\n').contains(['\n', '\r']),
            "{line:?}"
        );
        // Whatever is no object is no line.
        for odd in ["", "[1]", "3", "\"x\"", "null", "nonsense", "{\"id\":1", "{} {}"] {
            assert!(remote_line(odd, &m).is_none(), "{odd:?}");
        }
        // An object that is neither an event nor a response (no id, or one that is none) is no line.
        for odd in [
            "{}",
            "{\"ok\":true}",
            "{\"id\":null,\"ok\":true}",
            "{\"id\":[1],\"ok\":true}",
        ] {
            assert!(remote_line(odd, &m).is_none(), "{odd:?}");
        }
    }

    #[test]
    fn the_full_list_forgets_a_waiting_computer_first_and_never_a_blocked_one() {
        let entry = |n: u8, decision: Decision, last_seen: u64| KnownComputer {
            machine_id: machine(n),
            key: String::new(),
            name: format!("c{n}"),
            decision,
            first_seen: 0,
            last_seen,
        };
        let none = BTreeSet::new();
        // A computer that waits goes before one that is let in, however old that one is.
        let list = [
            entry(1, Decision::Allowed, 10),
            entry(2, Decision::Waiting, 500),
            entry(3, Decision::Waiting, 400),
            entry(4, Decision::Blocked, 1),
        ];
        assert_eq!(forget_index(&list, &none), Some(2));
        // Among the ones let in: one without a channel first, then the one not seen for the longest.
        let list = [
            entry(1, Decision::Allowed, 10),
            entry(2, Decision::Allowed, 20),
            entry(3, Decision::Blocked, 1),
        ];
        assert_eq!(forget_index(&list, &none), Some(0));
        assert_eq!(forget_index(&list, &BTreeSet::from([machine(1)])), Some(1));
        // A block is never forgotten.
        let list = [entry(1, Decision::Blocked, 1), entry(2, Decision::Blocked, 2)];
        assert_eq!(forget_index(&list, &none), None);
    }

    #[test]
    fn the_ops_of_this_computer_alone_are_refused_to_another() {
        use smurg_proto::local::*;
        for op in [
            Op::Stop(StopParams {}),
            Op::LoginLogout(LogoutParams {}),
            Op::LoginCancel(LoginCancelParams {}),
        ] {
            assert!(remote_refuses(&op), "{}", op.name());
        }
        for op in [
            Op::Status(StatusParams {}),
            Op::WorkspaceList(WorkspaceListParams {}),
            Op::ComputerAllow(ComputerAllowParams { machine: machine(2) }),
        ] {
            assert!(!remote_refuses(&op), "{}", op.name());
        }
    }

    #[test]
    fn a_fingerprint_is_the_start_of_the_machine_id() {
        let m = machine(9);
        let f = fingerprint(&m);
        assert_eq!(f.len(), 19);
        assert_eq!(f.replace('-', ""), m.to_string()[..16]);
    }
}
