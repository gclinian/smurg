//! The room socket of each workspace (section 5): connect with the session token and the machine's
//! public key, prove the key ([`open_room`]: the relay's `challenge`, our `prove`), reconnect with
//! backoff, ping, presence (`hello`, `peer.online`, `peer.offline`), `unreachable` and `bye`, and the
//! routing of binary frames to one channel actor per other machine ([`crate::peers`]).
//!
//! One task per workspace while logged in. The task owns the socket; the actors send their frames
//! through a bounded queue to the socket's writer. A slow actor (its inbound queue full) is dropped,
//! so one peer never holds up the others.

use crate::net::{self, WsError};
use crate::peers::{self, ActorIn, PeerHandle};
use crate::pty::Chunk;
use crate::{Daemon, lock, util};
use futures_util::{SinkExt, StreamExt};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::peer::PeerMsg;
use smurg_proto::relay::{
    BYE_ACCOUNT_FULL, BYE_GOING_AWAY, BYE_MACHINE_TAKEN, BYE_NOT_A_MEMBER, BYE_REPLACED, BYE_ROOM_FULL,
    BYE_SHARING_STOPPED, BYE_UNAUTHORIZED, Bytes32, MachineMsg, NOT_SHARED, NOT_SHARED_TOO_OLD, PeerPresence,
    RelayMsg, admission_mac, decode_frame, ws_path,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

/// A `ping` is sent this often.
const PING_EVERY: Duration = Duration::from_secs(20);
/// A socket that received nothing for this long is dropped and opened again.
const IDLE_LIMIT: Duration = Duration::from_secs(65);
/// The longest wait between two connection attempts.
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Frames queued for the socket writer.
const WRITE_QUEUE: usize = 1024;
/// Frames queued for one channel actor; a peer that fills it is dropped.
pub(crate) const ACTOR_QUEUE: usize = 256;
/// How long the relay may take to send its admission challenge.
const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(10);

const TOO_OLD: &str = "this relay is too old for this smurg: it does not ask for the machine key proof \
                       (DESIGN.md section 5); update the relay";

/// Opens a workspace's room socket and proves this machine's key (DESIGN.md section 5): connects with
/// `?key=<our X25519 public key>`, waits for the relay's `challenge`, answers `prove` with the MAC
/// keyed by our static private key. The relay then sends `hello` (read by the caller) or `bye 4006`.
/// A relay that sends anything else first is too old.
pub(crate) async fn open_room(
    d: &Daemon,
    origin: &net::Origin,
    ws: &WorkspaceId,
    bearer: &str,
) -> Result<net::RoomSocket, WsError> {
    let path = ws_path(ws, &d.keypair().public, None);
    open_socket(d, origin, &path, ws, bearer).await
}

/// [`open_room`] for the room socket at `path`, whose admission proof names `room`: a workspace's
/// room, or the room of the account's own computers ([`crate::own`]).
pub(crate) async fn open_socket(
    d: &Daemon,
    origin: &net::Origin,
    path: &str,
    room: &WorkspaceId,
    bearer: &str,
) -> Result<net::RoomSocket, WsError> {
    let kp = d.keypair();
    let ws = room;
    let mut sock = match net::ws_connect(origin, path, bearer).await {
        Ok(s) => s,
        // An old relay reads only ?machine= and refuses the request without it.
        Err(WsError::Refused {
            status: 400, message, ..
        }) if message.contains("?machine=") => return Err(WsError::Other(TOO_OLD.into())),
        Err(e) => return Err(e),
    };
    let deadline = Instant::now() + CHALLENGE_TIMEOUT;
    let (relay_key, nonce) = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let m = match tokio::time::timeout(left, sock.next()).await {
            Err(_) => {
                return Err(WsError::Other(
                    "the relay sent no admission challenge in time".into(),
                ));
            }
            Ok(Some(Ok(m))) => m,
            Ok(_) => {
                return Err(WsError::Other(
                    "the room socket closed before the admission".into(),
                ));
            }
        };
        match m {
            Message::Text(t) => match RelayMsg::from_json(t.as_str()) {
                Ok(RelayMsg::Challenge { relay_key, nonce }) => break (relay_key.0, nonce.0),
                Ok(RelayMsg::Bye { code, reason }) => {
                    return Err(WsError::Other(format!(
                        "the relay closed the room socket ({code}: {reason})"
                    )));
                }
                // `hello` (or anything else) before a challenge: a relay without the proof.
                _ => return Err(WsError::Other(TOO_OLD.into())),
            },
            Message::Ping(_) | Message::Pong(_) => {}
            _ => return Err(WsError::Other(TOO_OLD.into())),
        }
    };
    let mac = admission_mac(&kp.private, &relay_key, ws, &nonce, &kp.public, &relay_key)
        .map_err(|_| WsError::Other("the relay sent an invalid admission key".into()))?;
    let prove = MachineMsg::Prove { mac: Bytes32(mac) }
        .to_json()
        .map_err(|e| WsError::Other(e.to_string()))?;
    sock.send(Message::Text(prove.into()))
        .await
        .map_err(|e| WsError::Other(format!("the room socket failed during the admission: {e}")))?;
    Ok(sock)
}

/// The key of a remote terminal this machine's app watches.
pub(crate) type ViewKey = (WorkspaceId, MachineId, SessionId);

/// The network side of the daemon: rooms, the relay's keys, a device login in progress, and the
/// remote terminals the interface watches.
#[derive(Default)]
pub(crate) struct Net {
    rooms: Mutex<HashMap<WorkspaceId, RoomCtl>>,
    pub jwks: tokio::sync::Mutex<Option<crate::account::JwksCache>>,
    pub login: Mutex<Option<crate::account::PendingLogin>>,
    /// Held by a `login.start` from its check for a reusable login to its store of a new one, so
    /// that two starts at once give one code.
    pub login_start: tokio::sync::Mutex<()>,
    /// The outcome of the last device-code login, by its device code (`login.wait` waits on it).
    pub login_done: crate::account::LoginDone,
    /// Why the last device-code login failed, and when (shown for 10 minutes).
    pub login_error: Mutex<Option<(String, Instant)>>,
    /// The room of the account's own computers and the channels in it (section 6a).
    pub own: crate::own::Own,
    /// The joins that wait for the owner's machine to allow this one, or gave up a short while ago
    /// (`join.start`; memory only).
    pub joins: Mutex<BTreeMap<WorkspaceId, crate::join::JoinEntry>>,
    pub views: Mutex<HashMap<ViewKey, broadcast::Sender<Arc<Chunk>>>>,
    /// Deleted workspaces the relay does not know of yet.
    pub ended: Mutex<Vec<crate::plan::Ended>>,
    /// The relay's last answer about the account's plan, and when.
    pub plan: Mutex<Option<crate::plan::Known>>,
}

struct RoomCtl {
    shared: Arc<RoomShared>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

/// One workspace's room as the rest of the daemon sees it.
pub(crate) struct RoomShared {
    pub ws: WorkspaceId,
    inner: Mutex<RoomInner>,
    /// The members changed, or the relay asked for them ([`crate::plan`]).
    pub report: tokio::sync::Notify,
    /// Held by the report that is on its way.
    pub reporting: tokio::sync::Mutex<()>,
}

#[derive(Default)]
pub(crate) struct RoomInner {
    /// The socket is up and `hello` was received.
    pub online: bool,
    /// The other machines in the room, as the relay reports them.
    pub present: BTreeMap<MachineId, PeerPresence>,
    /// The machines with a channel that finished its hello.
    pub peers: HashMap<MachineId, Arc<PeerHandle>>,
    /// The channel actors (one per other machine that is in the room).
    pub actors: HashMap<MachineId, mpsc::Sender<ActorIn>>,
    /// The last problem, for the status view.
    pub last_error: Option<String>,
    /// The relay said that the owner's plan does not share the workspace now.
    pub unshared: bool,
    /// The relay asked this connection who the members are.
    pub reports: bool,
    /// The roster version the relay took on this connection.
    pub reported: Option<u64>,
}

impl RoomShared {
    pub fn inner(&self) -> std::sync::MutexGuard<'_, RoomInner> {
        lock(&self.inner)
    }

    /// Removes the established peer `machine` when it is still `h`.
    pub fn remove_peer(&self, machine: &MachineId, h: &Arc<PeerHandle>) {
        let mut i = self.inner();
        if i.peers.get(machine).is_some_and(|p| Arc::ptr_eq(p, h)) {
            i.peers.remove(machine);
        }
    }
}

/// How a room socket ended.
pub(crate) enum End {
    /// The room was stopped.
    Stop,
    /// The relay refused the login: no new attempt until the next login.
    Unauthorized(String),
    /// Connect again, after at least this long.
    Retry(Duration),
}

impl Daemon {
    /// Starts the room of every workspace that lives at the relay this machine is logged in to.
    pub(crate) fn start_rooms(self: &Arc<Self>) {
        for ws in self.workspace_ids() {
            self.ensure_room(ws);
        }
        self.start_own();
    }

    /// Starts the room of a workspace (when logged in and not running yet).
    pub(crate) fn ensure_room(self: &Arc<Self>, ws: WorkspaceId) {
        let Some(creds) = self.state().credentials.clone() else {
            return;
        };
        let relay_ok = self
            .state()
            .workspaces
            .get(&ws)
            .is_some_and(|w| w.meta.relay.as_ref().is_none_or(|r| r == &creds.account.relay));
        if !relay_ok {
            return;
        }
        let mut rooms = lock(&self.net.rooms);
        if let Some(r) = rooms.get(&ws)
            && !r.task.is_finished()
        {
            return;
        }
        let shared = Arc::new(RoomShared {
            ws,
            inner: Mutex::new(RoomInner::default()),
            report: tokio::sync::Notify::new(),
            reporting: tokio::sync::Mutex::new(()),
        });
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(room_loop(self.clone(), shared.clone(), stop_rx));
        rooms.insert(ws, RoomCtl { shared, stop, task });
    }

    /// Stops one room: closes its socket and every channel.
    pub(crate) fn stop_room(&self, ws: &WorkspaceId) {
        let r = lock(&self.net.rooms).remove(ws);
        if let Some(r) = r {
            let _ = r.stop.send(true);
            let mut i = r.shared.inner();
            i.actors.clear();
            i.online = false;
        }
    }

    /// Stops every room (logout, shutdown).
    pub(crate) fn stop_rooms(&self) {
        let all: Vec<WorkspaceId> = lock(&self.net.rooms).keys().copied().collect();
        for ws in all {
            self.stop_room(&ws);
        }
        self.stop_own();
    }

    pub(crate) fn room(&self, ws: &WorkspaceId) -> Option<Arc<RoomShared>> {
        lock(&self.net.rooms).get(ws).map(|r| r.shared.clone())
    }

    /// True when the workspace's room socket is up.
    pub(crate) fn is_online(&self, ws: &WorkspaceId) -> bool {
        self.room(ws).is_some_and(|r| r.inner().online)
    }

    /// The other machines in the room now.
    pub(crate) fn present(&self, ws: &WorkspaceId) -> BTreeMap<MachineId, PeerPresence> {
        self.room(ws)
            .map(|r| r.inner().present.clone())
            .unwrap_or_default()
    }

    /// The established channel to a machine.
    pub(crate) fn peer_handle(&self, ws: &WorkspaceId, m: &MachineId) -> Option<Arc<PeerHandle>> {
        self.room(ws).and_then(|r| r.inner().peers.get(m).cloned())
    }

    /// Every established channel of a workspace.
    pub(crate) fn peer_handles(&self, ws: &WorkspaceId) -> Vec<Arc<PeerHandle>> {
        self.room(ws)
            .map(|r| r.inner().peers.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Sends an event to every established peer of a workspace (never waits: a full queue misses it).
    pub(crate) fn broadcast_peers(&self, ws: &WorkspaceId, msg: &PeerMsg, except: &[MachineId]) {
        for h in self.peer_handles(ws) {
            if !except.contains(&h.machine) {
                let _ = h.out.try_send(msg.clone());
            }
        }
    }

    /// Tells every channel actor of a workspace something.
    pub(crate) fn notify_actors(&self, ws: &WorkspaceId, what: fn() -> ActorIn) {
        if let Some(r) = self.room(ws) {
            let actors: Vec<mpsc::Sender<ActorIn>> = r.inner().actors.values().cloned().collect();
            for a in actors {
                let _ = a.try_send(what());
            }
        }
    }

    /// Wakes the outbox of every established peer of a workspace.
    pub(crate) fn poke_outbox(&self, ws: &WorkspaceId) {
        for h in self.peer_handles(ws) {
            h.outbox.notify_one();
        }
    }

    /// The error for an op that needs a machine that has no channel now.
    pub(crate) fn offline_error(&self, ws: &WorkspaceId, m: &MachineId) -> crate::ApiError {
        let name = self
            .state()
            .workspaces
            .get(ws)
            .and_then(|w| w.roster.machine(m).map(|x| x.name.clone()))
            .unwrap_or_else(|| m.to_string());
        if self.state().credentials.is_none() {
            return crate::ApiError::unavailable(format!(
                "the machine {name} is not reachable: this machine is not logged in at a relay (smurg login)"
            ));
        }
        crate::ApiError::unavailable(format!(
            "the machine {name} is not reachable now (it is offline or has no channel to this machine yet)"
        ))
    }
}

pub(crate) fn jitter(d: Duration) -> Duration {
    let r = util::random8().map(|b| b[0]).unwrap_or(128) as u64;
    // 75 % to 125 %
    d.mul_f64(0.75 + (r as f64) / 512.0)
}

async fn room_loop(d: Arc<Daemon>, shared: Arc<RoomShared>, mut stop: watch::Receiver<bool>) {
    let ws = shared.ws;
    let mut backoff = Duration::from_secs(1);
    loop {
        if *stop.borrow() {
            break;
        }
        let Some(creds) = d.state().credentials.clone() else {
            break;
        };
        let origin = match net::parse_origin(&creds.account.relay) {
            Ok(o) => o,
            Err(e) => {
                shared.inner().last_error = Some(e.message);
                break;
            }
        };
        let mut wait = backoff;
        match open_room(&d, &origin, &ws, &creds.session_token).await {
            Ok(sock) => {
                let started = Instant::now();
                let end = run_socket(&d, &shared, sock, &mut stop).await;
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
            Err(WsError::Refused {
                status,
                code,
                message,
            }) => {
                let unclaimed = status == 404 || code == Some(ErrorCode::NoWorkspace);
                if unclaimed && d.owns(&ws) {
                    match d.claim_workspace(&ws).await {
                        Ok(()) => continue,
                        Err(e) => {
                            d.claim_failed(&ws, &e);
                            shared.inner().last_error = Some(e.message);
                        }
                    }
                } else {
                    if status == 403 && [NOT_SHARED, NOT_SHARED_TOO_OLD].contains(&message.as_str()) {
                        stopped_sharing(&d, &shared);
                    }
                    shared.inner().last_error =
                        Some(format!("the relay refused the room ({status}): {message}"));
                }
            }
            Err(WsError::Other(m)) => shared.inner().last_error = Some(m),
        }
        tokio::select! {
            _ = tokio::time::sleep(jitter(wait)) => {}
            _ = stop.changed() => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    went_offline(&d, &shared);
}

fn stopped_sharing(d: &Daemon, shared: &RoomShared) {
    if !std::mem::replace(&mut shared.inner().unshared, true) {
        d.publish_roster(&shared.ws);
    }
}

fn went_offline(d: &Arc<Daemon>, shared: &Arc<RoomShared>) {
    let was = {
        let mut i = shared.inner();
        let was = i.online || !i.present.is_empty();
        i.online = false;
        i.present.clear();
        i.actors.clear();
        was
    };
    if was {
        d.publish_roster(&shared.ws);
    }
}

async fn run_socket(
    d: &Arc<Daemon>,
    shared: &Arc<RoomShared>,
    sock: net::RoomSocket,
    stop: &mut watch::Receiver<bool>,
) -> End {
    let me = d.machine_id();
    let reporter = tokio::spawn(crate::plan::report_loop(d.clone(), shared.clone()));
    let end = pump_socket(
        sock,
        stop,
        |wtx, msg| on_control(d, shared, wtx, me, msg),
        |wtx, b| route_frame(d, shared, wtx, me, b),
        || shared.inner().actors.clear(),
    )
    .await;
    reporter.abort();
    end
}

/// Runs an admitted room socket until it ends: the writer task behind a bounded queue, the pings, the
/// idle limit, and every control message and binary frame handed to the caller with that queue.
/// `on_control` ends the socket by answering how. `on_end` drops what still holds the queue (the
/// channel actors), so that the writer can finish.
pub(crate) async fn pump_socket(
    sock: net::RoomSocket,
    stop: &mut watch::Receiver<bool>,
    mut on_control: impl FnMut(&mpsc::Sender<Message>, RelayMsg) -> Option<End>,
    mut on_frame: impl FnMut(&mpsc::Sender<Message>, &[u8]),
    on_end: impl FnOnce(),
) -> End {
    let (mut sink, mut stream) = sock.split();
    let (wtx, mut wrx) = mpsc::channel::<Message>(WRITE_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(m) = wrx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_rx = Instant::now();
    let end = loop {
        tokio::select! {
            _ = stop.changed() => break End::Stop,
            _ = ping.tick() => {
                if last_rx.elapsed() > IDLE_LIMIT {
                    break End::Retry(Duration::from_secs(1));
                }
                if let Ok(t) = MachineMsg::Ping.to_json() {
                    let _ = wtx.try_send(Message::Text(t.into()));
                }
            }
            m = stream.next() => {
                let Some(Ok(m)) = m else { break End::Retry(Duration::from_secs(1)) };
                last_rx = Instant::now();
                match m {
                    Message::Text(t) => {
                        let Ok(msg) = RelayMsg::from_json(t.as_str()) else { continue };
                        if let Some(end) = on_control(&wtx, msg) {
                            break end;
                        }
                    }
                    Message::Binary(b) => on_frame(&wtx, &b),
                    Message::Close(_) => break End::Retry(Duration::from_secs(1)),
                    _ => {}
                }
            }
        }
    };
    drop(wtx);
    on_end();
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    end
}

fn on_control(
    d: &Arc<Daemon>,
    shared: &Arc<RoomShared>,
    wtx: &mpsc::Sender<Message>,
    me: MachineId,
    msg: RelayMsg,
) -> Option<End> {
    match msg {
        RelayMsg::Hello {
            peers,
            report_members,
            ..
        } => {
            {
                let mut i = shared.inner();
                i.reports = report_members;
                i.reported = None;
                i.online = true;
                i.last_error = None;
                i.unshared = false;
                i.present = peers
                    .into_iter()
                    .filter(|p| p.machine != me)
                    .map(|p| (p.machine, p))
                    .collect();
            }
            if report_members {
                shared.report.notify_one();
            }
            let present: Vec<MachineId> = shared.inner().present.keys().copied().collect();
            for m in present {
                if let Some(a) = ensure_actor(d, shared, wtx, m) {
                    let _ = a.try_send(ActorIn::Dial);
                }
            }
            d.publish_roster(&shared.ws);
        }
        RelayMsg::PeerOnline { machine, user, owner } => {
            if machine != me {
                shared
                    .inner()
                    .present
                    .insert(machine, PeerPresence { machine, user, owner });
                if let Some(a) = ensure_actor(d, shared, wtx, machine) {
                    let _ = a.try_send(ActorIn::Dial);
                }
                d.publish_roster(&shared.ws);
            }
        }
        RelayMsg::PeerOffline { machine } => {
            {
                let mut i = shared.inner();
                i.present.remove(&machine);
                // Dropping the sender ends the actor, which tears the channel down.
                i.actors.remove(&machine);
            }
            d.publish_roster(&shared.ws);
        }
        RelayMsg::Unreachable { machine } => {
            let a = shared.inner().actors.get(&machine).cloned();
            if let Some(a) = a {
                let _ = a.try_send(ActorIn::Unreachable);
            }
        }
        // A second challenge after the admission is not part of the protocol: ignore it.
        RelayMsg::Pong | RelayMsg::Challenge { .. } => {}
        RelayMsg::Bye { code, reason } => {
            let note = format!("the relay closed the room socket ({code}: {reason})");
            shared.inner().last_error = Some(note.clone());
            if code == BYE_SHARING_STOPPED {
                stopped_sharing(d, shared);
            }
            return Some(match code {
                // A refused admission proof is not a login problem: try again later.
                BYE_UNAUTHORIZED if reason.contains("admission") => End::Retry(Duration::from_secs(60)),
                BYE_UNAUTHORIZED => End::Unauthorized(format!("{note}: log in again")),
                BYE_REPLACED => End::Retry(Duration::from_secs(30)),
                BYE_MACHINE_TAKEN | BYE_ROOM_FULL | BYE_ACCOUNT_FULL | BYE_SHARING_STOPPED
                | BYE_NOT_A_MEMBER => End::Retry(Duration::from_secs(60)),
                BYE_GOING_AWAY => End::Retry(Duration::from_secs(1)),
                _ => End::Retry(Duration::from_secs(5)),
            });
        }
    }
    None
}

fn ensure_actor(
    d: &Arc<Daemon>,
    shared: &Arc<RoomShared>,
    wtx: &mpsc::Sender<Message>,
    m: MachineId,
) -> Option<mpsc::Sender<ActorIn>> {
    let mut i = shared.inner();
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
    tokio::spawn(peers::run_actor(d.clone(), shared.clone(), m, wtx.clone(), rx));
    Some(tx)
}

fn route_frame(
    d: &Arc<Daemon>,
    shared: &Arc<RoomShared>,
    wtx: &mpsc::Sender<Message>,
    me: MachineId,
    b: &[u8],
) {
    let Ok((src, payload)) = decode_frame(b) else {
        return;
    };
    if src == me || payload.len() > peers::MAX_WIRE_PAYLOAD {
        return;
    }
    let Some(a) = ensure_actor(d, shared, wtx, src) else {
        return;
    };
    match a.try_send(ActorIn::Frame(payload.to_vec())) {
        Ok(()) => {}
        Err(_) => {
            // Too slow (or gone): drop the actor and with it the channel. A new frame starts over.
            let mut i = shared.inner();
            if i.actors.get(&src).is_some_and(|x| x.same_channel(&a)) {
                i.actors.remove(&src);
            }
        }
    }
}
