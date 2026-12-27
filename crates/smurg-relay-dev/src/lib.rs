//! `smurg-relay-dev`: a native smurg relay for development and tests (DESIGN.md section 5), a tokio
//! shell around `smurg-relay-core`: in-memory storage, the dev login on by default, the bearer of the
//! room socket in `Authorization` or `?token=`. Every room socket proves its machine key before it joins
//! the room (`smurg_relay_core::admission`), exactly as on the Worker.
//!
//! Tests start one in-process with [`spawn`]:
//!
//! ```no_run
//! # async fn f() -> std::io::Result<()> {
//! let relay = smurg_relay_dev::spawn(smurg_relay_dev::DevRelayConfig::default()).await?;
//! println!("relay at {}", relay.url);
//! relay.shutdown().await;
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::routing::any;
use futures_util::{SinkExt, StreamExt};
use smurg_proto::SigningKey;
use smurg_proto::ids::{UserId, WorkspaceId};
use smurg_proto::relay::{BYE_GOING_AWAY, BYE_UNAUTHORIZED, Jwks, MAX_FRAME_BYTES, PlanResponse, RelayMsg};
use smurg_relay_core::http::MAX_BODY_BYTES;
use smurg_relay_core::memory::MemoryStorage;
use smurg_relay_core::platform::{Random, SystemClock};
use smurg_relay_core::{
    Admission, Clock, ConnId, Effect, Frame, NoOidc, PendingProof, ProofOutcome, Relay, RelayConfig, Room,
};
pub use smurg_relay_core::{PlanConfig, plan};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Frames queued for one socket before the relay drops it as too slow.
const SEND_QUEUE: usize = 256;
/// How often a relay with a plan looks for sockets whose time is over.
const DUE_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// How to run the dev relay.
#[derive(Clone)]
pub struct DevRelayConfig {
    /// The address to bind (default `127.0.0.1`).
    pub host: IpAddr,
    /// The port (default `0`: any free port).
    pub port: u16,
    /// The dev login (default on).
    pub dev_login: bool,
    /// The bearer of the room socket as `?token=` (default on).
    pub query_token: bool,
    /// The signing key (default: a new random key).
    pub signing_key: Option<SigningKey>,
    /// The issuer (default `http://<bound address>`).
    pub issuer: Option<String>,
    /// The origins of the web app (default none).
    pub web_origins: Vec<String>,
    /// Charge for shared workspaces (default not).
    pub plan: Option<PlanConfig>,
}

impl Default for DevRelayConfig {
    fn default() -> Self {
        DevRelayConfig {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            dev_login: true,
            query_token: true,
            signing_key: None,
            issuer: None,
            web_origins: Vec::new(),
            plan: None,
        }
    }
}

impl std::fmt::Debug for DevRelayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevRelayConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("dev_login", &self.dev_login)
            .field("query_token", &self.query_token)
            .field("issuer", &self.issuer)
            .field("web_origins", &self.web_origins)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

/// A running dev relay.
pub struct RelayHandle {
    /// `http://127.0.0.1:<port>` (no trailing slash): the issuer and the base of every route; the
    /// room socket is at `ws://…/ws/<id>`, the room of an account's own computers at `ws://…/ws/own`.
    pub url: String,
    /// The bound address.
    pub addr: SocketAddr,
    /// The relay's public keys (what `/.well-known/jwks.json` serves).
    pub jwks: Jwks,
    state: Shared,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl RelayHandle {
    /// The room socket URL base: `ws://127.0.0.1:<port>`.
    pub fn ws_url(&self) -> String {
        self.url.replacen("http://", "ws://", 1)
    }

    /// Does what a payment (or the end of one) does: writes down the subscription of an account and looks
    /// at the rooms again. Only with a plan.
    pub async fn set_subscription(&self, user: &UserId, subscription: Option<plan::Subscription>) {
        let Some(cfg) = &self.state.relay.config().plan else {
            return;
        };
        let now = SystemClock.now_ms();
        let storage = self.state.relay.storage();
        if let Ok(done) =
            plan::set_subscription(storage, Some(cfg), &plan::plan_id(user), subscription, now, now).await
        {
            for ws in done.rooms {
                recheck(&self.state, ws, Ask::All).await;
            }
        }
    }

    /// Where an account stands (what `GET /api/plan` answers it).
    pub async fn plan_of(&self, user: &UserId) -> Option<PlanResponse> {
        let cfg = self.state.relay.config().plan.as_ref();
        plan::view(self.state.relay.storage(), cfg, user, SystemClock.now_ms())
            .await
            .ok()
    }

    /// Stops accepting, closes every room socket with `bye 4007` and waits for the server to end.
    pub async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl std::fmt::Debug for RelayHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayHandle")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

struct OsRandom;
impl Random for OsRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), String> {
        getrandom::fill(buf).map_err(|e| e.to_string())
    }
}

/// A new random signing key.
pub fn generate_signing_key() -> std::io::Result<SigningKey> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(SigningKey::from_bytes(&b))
}

enum Out {
    Frame(Frame),
    Close(u16, String),
}

struct RoomState {
    room: Room,
    senders: HashMap<ConnId, mpsc::Sender<Out>>,
}

impl RoomState {
    /// Executes effects; a socket whose queue is full is closed and dropped from the room.
    fn run(&mut self, effects: Vec<Effect>) {
        let mut pending = effects;
        while !pending.is_empty() {
            let mut next = Vec::new();
            for e in pending {
                match e {
                    Effect::Send { conn, frame } => {
                        let full = match self.senders.get(&conn) {
                            Some(tx) => tx.try_send(Out::Frame(frame)).is_err(),
                            None => false,
                        };
                        if full {
                            // too slow (or gone): drop it; the others see peer.offline
                            self.senders.remove(&conn);
                            next.extend(self.room.disconnect(conn));
                        }
                    }
                    Effect::Close { conn, code, reason } => {
                        if let Some(tx) = self.senders.remove(&conn) {
                            let _ = tx.try_send(Out::Close(code, reason));
                        }
                    }
                    // The room itself lives in memory here.
                    Effect::Store(_) => {}
                }
            }
            pending = next;
        }
    }
}

/// The key of a room. An own room is keyed by its account, so it can never be the entry of a
/// workspace's room, even when a workspace is claimed under the id derived from that account.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RoomKey {
    Workspace(WorkspaceId),
    Own(UserId),
}

impl RoomKey {
    fn of(admission: &Admission) -> RoomKey {
        if admission.own {
            RoomKey::Own(admission.owner_user.clone())
        } else {
            RoomKey::Workspace(admission.workspace)
        }
    }
}

struct AppState {
    relay: Relay<MemoryStorage, NoOidc>,
    rooms: Mutex<HashMap<RoomKey, RoomState>>,
    next_conn: AtomicU64,
}

type Shared = Arc<AppState>;

/// Binds and starts a dev relay; returns once it accepts connections.
pub async fn spawn(config: DevRelayConfig) -> std::io::Result<RelayHandle> {
    let listener = TcpListener::bind(SocketAddr::new(config.host, config.port)).await?;
    let addr = listener.local_addr()?;
    let issuer = config.issuer.clone().unwrap_or_else(|| format!("http://{addr}"));
    let key = match config.signing_key.clone() {
        Some(k) => k,
        None => generate_signing_key()?,
    };
    let mut rc = RelayConfig::new(issuer, key);
    rc.dev_login = config.dev_login;
    rc.query_token = config.query_token;
    rc.web_origins = config.web_origins.clone();
    rc.plan = config.plan.clone();
    let jwks = rc.jwks();
    let url = rc.issuer.clone();
    let clock = SystemClock;
    let storage = MemoryStorage::new(move || clock.now_ms());
    let state: Shared = Arc::new(AppState {
        relay: Relay::new(rc, storage, NoOidc, Box::new(SystemClock), Box::new(OsRandom)),
        rooms: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
    });
    if config.plan.is_some() {
        // Ends with the relay's last reference to its state.
        let weak = Arc::downgrade(&state);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(DUE_EVERY).await;
                let Some(state) = weak.upgrade() else { break };
                let rooms: Vec<WorkspaceId> = match state.rooms.lock() {
                    Ok(rooms) => rooms
                        .keys()
                        .filter_map(|k| match k {
                            RoomKey::Workspace(ws) => Some(*ws),
                            RoomKey::Own(_) => None,
                        })
                        .collect(),
                    Err(_) => break,
                };
                for ws in rooms {
                    recheck(&state, ws, Ask::Due).await;
                }
            }
        });
    }
    let app = Router::new()
        .route("/ws/{*rest}", any(ws_handler))
        .fallback(http_handler)
        .with_state(state.clone());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let st = state.clone();
    let task = tokio::spawn(async move {
        let shutdown = async move {
            let _ = stop_rx.await;
            close_all_rooms(&st);
        };
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(shutdown)
            .await;
    });
    Ok(RelayHandle {
        url,
        addr,
        jwks,
        state,
        stop: Some(stop_tx),
        task: Some(task),
    })
}

/// Which sockets of a room [`recheck`] asks about.
#[derive(Clone, Copy)]
enum Ask {
    /// All.
    All,
    /// Those whose time is over.
    Due,
    /// One.
    One(ConnId),
}

/// Asks again what the sockets of a room may do.
async fn recheck(state: &AppState, ws: WorkspaceId, ask: Ask) {
    let now = SystemClock.now_ms();
    let key = RoomKey::Workspace(ws);
    let (owner, sockets) = {
        let Ok(rooms) = state.rooms.lock() else { return };
        let Some(rs) = rooms.get(&key) else { return };
        let sockets: Vec<_> = match ask {
            Ask::Due => rs.room.due(now),
            Ask::All => rs.room.connections().cloned().collect(),
            Ask::One(conn) => rs.room.attachment(conn).cloned().into_iter().collect(),
        };
        (rs.room.owner_user().clone(), sockets)
    };
    if sockets.is_empty() {
        return;
    }
    let plan = state.relay.config().plan.as_ref();
    let Ok(next) = plan::recheck(state.relay.storage(), plan, ws, &owner, &sockets, now).await else {
        return;
    };
    if let Ok(mut rooms) = state.rooms.lock()
        && let Some(rs) = rooms.get_mut(&key)
    {
        for (conn, access) in next {
            let effects = rs.room.set_access(conn, access);
            rs.run(effects);
        }
    }
}

fn close_all_rooms(state: &AppState) {
    if let Ok(mut rooms) = state.rooms.lock() {
        for rs in rooms.values_mut() {
            let effects = rs.room.close_all(BYE_GOING_AWAY, "the relay is shutting down");
            rs.run(effects);
        }
        rooms.clear();
    }
}

async fn to_core(
    parts: &axum::http::request::Parts,
    body: Body,
    peer: SocketAddr,
) -> Result<smurg_relay_core::Request, smurg_relay_core::Response> {
    let body = match to_bytes(body, MAX_BODY_BYTES + 1).await {
        Ok(b) => b,
        Err(_) => {
            return Err(smurg_relay_core::Response::error(
                413,
                smurg_proto::ErrorCode::TooLarge,
                "request body too large",
            ));
        }
    };
    Ok(smurg_relay_core::Request {
        method: parts.method.as_str().to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        headers: parts
            .headers
            .iter()
            .filter_map(|(n, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (n.as_str().to_ascii_lowercase(), v.to_string()))
            })
            .collect(),
        body: body.to_vec(),
        client_ip: Some(peer.ip().to_string()),
    })
}

fn core_to_axum(r: smurg_relay_core::Response) -> axum::response::Response {
    let mut res = axum::response::Response::new(Body::from(r.body));
    *res.status_mut() = StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (n, v) in r.headers {
        if let (Ok(n), Ok(v)) = (HeaderName::try_from(n), HeaderValue::try_from(v)) {
            res.headers_mut().append(n, v);
        }
    }
    res
}

async fn http_handler(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: axum::extract::Request,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    match to_core(&parts, body, peer).await {
        Ok(r) => {
            let res = state.relay.handle(&r).await;
            for ws in &res.rooms {
                recheck(&state, *ws, Ask::All).await;
            }
            core_to_axum(res)
        }
        Err(r) => core_to_axum(r),
    }
}

async fn ws_handler(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    req: axum::extract::Request,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    let core_req = match to_core(&parts, body, peer).await {
        Ok(r) => r,
        Err(r) => return core_to_axum(r),
    };
    let admission = match state.relay.admit(&core_req).await {
        Ok(a) => a,
        Err(r) => return core_to_axum(r),
    };
    let Ok(ws) = ws else {
        // admitted but not an upgrade: the core's answer (426)
        return core_to_axum(state.relay.handle(&core_req).await);
    };
    // A little over the frame limit, so the room (not the socket layer) refuses an oversized frame
    // with bye 4005.
    ws.max_message_size(MAX_FRAME_BYTES + 64 * 1024)
        .max_frame_size(MAX_FRAME_BYTES + 64 * 1024)
        .on_upgrade(move |socket| run_socket(state, admission, socket))
}

/// The admission proof (DESIGN.md section 5): sends the challenge and waits at most
/// [`smurg_relay_core::admission::PROOF_TIMEOUT_MS`] for a correct `prove`. Every other frame is
/// dropped; the socket is not in the room and receives nothing else. `true` when proven.
async fn prove_key(
    state: &Shared,
    admission: &Admission,
    conn: ConnId,
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    tx: &mpsc::Sender<Out>,
) -> bool {
    let now = SystemClock.now_ms();
    let Ok((pending, challenge)) = PendingProof::new(conn, admission, &OsRandom, now) else {
        let _ = tx.try_send(Out::Close(
            smurg_proto::relay::BYE_GOING_AWAY,
            "no randomness available".into(),
        ));
        return false;
    };
    let send = |effects: Vec<Effect>| {
        for e in effects {
            let _ = match e {
                Effect::Send { frame, .. } => tx.try_send(Out::Frame(frame)),
                Effect::Close { code, reason, .. } => tx.try_send(Out::Close(code, reason)),
                Effect::Store(_) => Ok(()),
            };
        }
    };
    send(vec![challenge]);
    let deadline = tokio::time::Instant::now()
        + std::time::Duration::from_millis(pending.deadline_ms.saturating_sub(now));
    let refused = loop {
        let msg = match tokio::time::timeout_at(deadline, stream.next()).await {
            Err(_) => break pending.timed_out(),
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_)))) => return false,
            Ok(Some(Ok(m))) => m,
        };
        let Message::Text(t) = msg else {
            continue; // binary, ping, pong: dropped before the proof
        };
        match pending.on_text(t.as_str(), SystemClock.now_ms()) {
            ProofOutcome::Proven { .. } => return true,
            ProofOutcome::Refused(effects) => break effects,
            ProofOutcome::Ignored => {}
        }
    };
    send(refused);
    // A storage error only loses one count of the limit; the socket is refused either way.
    let _ = state
        .relay
        .note_failed_proof(&admission.account.user, &admission.workspace)
        .await;
    false
}

async fn run_socket(state: Shared, admission: Admission, socket: WebSocket) {
    let conn = state.next_conn.fetch_add(1, Ordering::Relaxed);
    let ws = RoomKey::of(&admission);
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Out>(SEND_QUEUE);

    let writer = tokio::spawn(async move {
        while let Some(out) = rx.recv().await {
            let msg = match out {
                Out::Frame(Frame::Text(t)) => Message::Text(Utf8Bytes::from(t)),
                Out::Frame(Frame::Binary(b)) => Message::Binary(Bytes::from(b)),
                Out::Close(code, reason) => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: Utf8Bytes::from(reason),
                        })))
                        .await;
                    break;
                }
            };
            if sink.send(msg).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    let accepted = if !prove_key(&state, &admission, conn, &mut stream, &tx).await {
        // Never in the room; dropping the sender ends the writer (after a bye, when one was queued).
        drop(tx);
        false
    } else {
        let Ok(mut rooms) = state.rooms.lock() else {
            return;
        };
        let rs = rooms.entry(ws.clone()).or_insert_with(|| RoomState {
            room: Room::new(admission.owner_user.clone())
                .asking_for_members(!admission.own && state.relay.config().plan.is_some()),
            senders: HashMap::new(),
        });
        // Only the account of an own room enters it. The admission gives this already; checked again
        // here so that a change of the routing cannot put two accounts into one own room.
        if admission.own && !(admission.fits_own_room() && rs.room.owner_user() == &admission.account.user) {
            let reason = "not this account's room";
            let bye = RelayMsg::Bye {
                code: BYE_UNAUTHORIZED,
                reason: reason.into(),
            };
            let _ = tx.try_send(Out::Frame(Frame::Text(bye.to_json().unwrap_or_default())));
            let _ = tx.try_send(Out::Close(BYE_UNAUTHORIZED, reason.into()));
            if rs.room.is_empty() {
                rooms.remove(&ws);
            }
            false
        } else {
            rs.senders.insert(conn, tx);
            let c = rs.room.connect_as(
                conn,
                admission.account.user.clone(),
                admission.machine,
                admission.access.clone(),
            );
            rs.run(c.effects);
            if c.accepted.is_none() {
                rs.senders.remove(&conn);
            }
            c.accepted.is_some()
        }
    };

    if accepted {
        // What it may do was asked before it proved its key; it may be different by now, and whoever
        // changed it did not see this socket in the room.
        if state.relay.config().plan.is_some()
            && !admission.own
            && admission.account.user != admission.owner_user
        {
            recheck(&state, admission.workspace, Ask::One(conn)).await;
        }
        while let Some(msg) = stream.next().await {
            let effects_for = |f: &mut dyn FnMut(&mut Room) -> Vec<Effect>| {
                if let Ok(mut rooms) = state.rooms.lock()
                    && let Some(rs) = rooms.get_mut(&ws)
                {
                    let e = f(&mut rs.room);
                    rs.run(e);
                    return rs.room.attachment(conn).is_some();
                }
                false
            };
            let still = match msg {
                Ok(Message::Binary(b)) => effects_for(&mut |r| r.binary(conn, b.to_vec())),
                Ok(Message::Text(t)) => effects_for(&mut |r| r.text(conn, t.as_str())),
                Ok(Message::Ping(_) | Message::Pong(_)) => true,
                Ok(Message::Close(_)) => false,
                Err(_) => {
                    effects_for(&mut |r| r.bad_frame(conn));
                    false
                }
            };
            if !still {
                break;
            }
        }
        if let Ok(mut rooms) = state.rooms.lock()
            && let Some(rs) = rooms.get_mut(&ws)
        {
            let e = rs.room.disconnect(conn);
            rs.senders.remove(&conn);
            rs.run(e);
            if rs.room.is_empty() {
                rooms.remove(&ws);
            }
        }
    }
    let _ = writer.await;
}

/// The public JWKS of a signing key, as JSON (for `--print-keys`).
pub fn jwks_json(key: &SigningKey) -> String {
    let rc = RelayConfig::new("http://localhost", key.clone());
    serde_json::to_string_pretty(&rc.jwks()).unwrap_or_default()
}

/// Parses a signing key given as 64 hex characters.
pub fn parse_signing_key(hex_key: &str) -> Option<SigningKey> {
    let mut b = [0u8; 32];
    hex::decode_to_slice(hex_key.trim(), &mut b).ok()?;
    Some(SigningKey::from_bytes(&b))
}
