//! The room socket of each workspace (section 5): connect with the session token, reconnect with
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
    BYE_ACCOUNT_FULL, BYE_GOING_AWAY, BYE_MACHINE_TAKEN, BYE_REPLACED, BYE_ROOM_FULL, BYE_UNAUTHORIZED,
    MachineMsg, PeerPresence, RelayMsg, decode_frame, ws_path,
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
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Frames queued for the socket writer.
const WRITE_QUEUE: usize = 1024;
/// Frames queued for one channel actor; a peer that fills it is dropped.
const ACTOR_QUEUE: usize = 256;

/// The key of a remote terminal this machine's app watches.
pub(crate) type ViewKey = (WorkspaceId, MachineId, SessionId);

/// The network side of the daemon: rooms, the relay's keys, a device login in progress, and the
/// remote terminals the app watches.
#[derive(Default)]
pub(crate) struct Net {
    rooms: Mutex<HashMap<WorkspaceId, RoomCtl>>,
    pub jwks: tokio::sync::Mutex<Option<crate::account::JwksCache>>,
    pub login: Mutex<Option<crate::account::PendingLogin>>,
    pub views: Mutex<HashMap<ViewKey, broadcast::Sender<Arc<Chunk>>>>,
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

enum End {
    Stop,
    Unauthorized(String),
    Retry(Duration),
}

impl Daemon {
    /// Starts the room of every workspace that lives at the relay this machine is logged in to.
    pub(crate) fn start_rooms(self: &Arc<Self>) {
        for ws in self.workspace_ids() {
            self.ensure_room(ws);
        }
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

fn jitter(d: Duration) -> Duration {
    let r = util::random8().map(|b| b[0]).unwrap_or(128) as u64;
    // 75 % to 125 %
    d.mul_f64(0.75 + (r as f64) / 512.0)
}

async fn room_loop(d: Arc<Daemon>, shared: Arc<RoomShared>, mut stop: watch::Receiver<bool>) {
    let ws = shared.ws;
    let me = d.machine_id();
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
        let path = ws_path(&ws, &me, None);
        let mut wait = backoff;
        match net::ws_connect(&origin, &path, &creds.session_token).await {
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
                        Err(e) => shared.inner().last_error = Some(e.message),
                    }
                } else {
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
    let me = d.machine_id();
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
                        if let Some(end) = on_control(d, shared, &wtx, me, msg) {
                            break end;
                        }
                    }
                    Message::Binary(b) => route_frame(d, shared, &wtx, me, &b),
                    Message::Close(_) => break End::Retry(Duration::from_secs(1)),
                    _ => {}
                }
            }
        }
    };
    drop(wtx);
    {
        let mut i = shared.inner();
        i.actors.clear();
    }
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
        RelayMsg::Hello { peers, .. } => {
            {
                let mut i = shared.inner();
                i.online = true;
                i.last_error = None;
                i.present = peers
                    .into_iter()
                    .filter(|p| p.machine != me)
                    .map(|p| (p.machine, p))
                    .collect();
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
        RelayMsg::Pong => {}
        RelayMsg::Bye { code, reason } => {
            let note = format!("the relay closed the room socket ({code}: {reason})");
            shared.inner().last_error = Some(note.clone());
            return Some(match code {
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
