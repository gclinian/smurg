//! Machine-to-machine channels (section 6): one actor per other machine in a room runs the Noise
//! handshake over the relay's binary frames (initiator = the lower machine id), checks the peer's static
//! key against the roster, exchanges the `Hello` (protocol, roster with the version rule, the grant
//! view), then carries requests, responses and events.
//!
//! Every failure (framing, crypto, protocol, a peer that is not in the roster) tears the channel down
//! and sends `Close`; the actor dials again with backoff while the machine is in the room and the roster.
//! Queues are bounded everywhere: a slow or hostile peer loses its channel, never anyone else's.

use crate::error::{ApiError, ApiResult};
use crate::room::RoomShared;
use crate::{Daemon, lock};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::noise::{Channel, Handshake, MAX_NOISE_MESSAGE, Side};
use smurg_proto::peer::{Hello, PeerError, PeerEvent, PeerMsg, PeerReq, PeerRes, Wire};
use smurg_proto::relay::encode_frame;
use smurg_proto::roster::SignedRoster;
use smurg_proto::types::{GrantView, SessionInfo};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

/// The largest frame payload an actor looks at: kind byte, invite id, one Noise message.
pub(crate) const MAX_WIRE_PAYLOAD: usize = 1 + 16 + MAX_NOISE_MESSAGE;
/// The largest message on a channel (a 4 MiB file plus framing; the Noise default is 16 MiB).
pub(crate) const MAX_PEER_MESSAGE: usize = 6 * 1024 * 1024;
/// The largest message before the peer's `Hello` was accepted (a hello, a join request): a machine
/// that has not shown a valid roster cannot make this one buffer megabytes.
pub(crate) const MAX_PRE_HELLO_MESSAGE: usize = 256 * 1024;
/// Requests in flight to one peer.
const MAX_PENDING: usize = 256;
/// Requests from one peer served at once.
const MAX_SERVING: usize = 16;
/// Messages queued to one peer.
const OUT_QUEUE: usize = 512;
/// A handshake (or the hello after it) must finish within this.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest wait between two dials.
const MAX_DIAL_BACKOFF: Duration = Duration::from_secs(30);

/// What the room task tells an actor.
pub(crate) enum ActorIn {
    /// A frame payload from the machine.
    Frame(Vec<u8>),
    /// Try to have a channel now.
    Dial,
    /// The roster changed: check the machine is still listed.
    RosterChanged,
    /// The relay could not deliver a frame to the machine.
    Unreachable,
}

/// An established channel, as the rest of the daemon uses it.
pub(crate) struct PeerHandle {
    pub ws: WorkspaceId,
    pub machine: MachineId,
    /// Messages to seal and send, in order.
    pub out: mpsc::Sender<PeerMsg>,
    /// The grant this machine's member has on the peer (its last hello or `Grants` event).
    pub grants_for_me: Mutex<GrantView>,
    /// The peer's sessions (its last `Sessions` event or `ListSessions` answer).
    pub sessions: Mutex<Vec<SessionInfo>>,
    /// The features the peer's hello named (`Hello.features`; none from smurg 0.8.3).
    pub features: Vec<String>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<PeerRes, PeerError>>>>,
    next_id: AtomicU64,
    /// Wakes the outbox pump.
    pub outbox: Notify,
    /// The peer's viewers of local terminals (`Attach`): one output forwarder per session.
    pub watching: Mutex<HashMap<SessionId, JoinHandle<()>>>,
    /// Bounds the requests from this peer served at once.
    pub busy: Arc<Semaphore>,
    /// Document updates and sync messages from this peer.
    pub doc_rate: Mutex<Bucket>,
    /// Awareness updates from this peer.
    pub awareness_rate: Mutex<Bucket>,
    /// `Mail` and `TaskOffer` requests from this peer.
    pub mail_rate: Mutex<Bucket>,
    /// The `Sessions` event did not fit in the queue: the latest list goes out when there is room.
    sessions_dirty: AtomicBool,
    /// The `Grants` event did not fit in the queue: the grant now goes out when there is room.
    grants_dirty: AtomicBool,
    /// Wakes the state pump.
    dirty: Notify,
}

/// A state event that must not be lost when a queue is full.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Dirty {
    /// `PeerEvent::Sessions`.
    Sessions,
    /// `PeerEvent::Grants`.
    Grants,
}

/// The mail and task offers one peer may send: a burst, then per second.
pub(crate) const MAIL_BURST: f64 = 60.0;
pub(crate) const MAIL_PER_SEC: f64 = 10.0;

/// The document updates (and sync messages) one peer may send: a burst, then per second.
pub(crate) const DOC_UPDATE_BURST: f64 = 400.0;
pub(crate) const DOC_UPDATES_PER_SEC: f64 = 200.0;
/// The awareness updates one peer may send: a burst, then per second.
pub(crate) const AWARENESS_BURST: f64 = 100.0;
pub(crate) const AWARENESS_PER_SEC: f64 = 50.0;

/// A request on its way: the answer comes on `rx`.
pub(crate) struct Pending {
    id: u64,
    rx: oneshot::Receiver<Result<PeerRes, PeerError>>,
}

impl PeerHandle {
    /// Sends a request and waits for its answer.
    pub async fn call(&self, body: PeerReq, timeout: Duration) -> ApiResult<PeerRes> {
        let p = self.send_req(body).await?;
        self.wait(p, timeout).await
    }

    /// Queues a request (requests leave in the order they were queued); [`PeerHandle::wait`] takes the
    /// answer.
    pub async fn send_req(&self, body: PeerReq) -> ApiResult<Pending> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut p = lock(&self.pending);
            if p.len() >= MAX_PENDING {
                return Err(ApiError::unavailable(
                    "too many requests in flight to that machine",
                ));
            }
            p.insert(id, tx);
        }
        let sent =
            tokio::time::timeout(Duration::from_secs(10), self.out.send(PeerMsg::Req { id, body })).await;
        if !matches!(sent, Ok(Ok(()))) {
            lock(&self.pending).remove(&id);
            return Err(ApiError::unavailable(
                "the channel to that machine is busy or closed",
            ));
        }
        Ok(Pending { id, rx })
    }

    /// The answer to a queued request.
    pub async fn wait(&self, p: Pending, timeout: Duration) -> ApiResult<PeerRes> {
        let Pending { id, rx } = p;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(res))) => Ok(res),
            Ok(Ok(Err(e))) => Err(ApiError::new(e.code, clip(&e.message))),
            Ok(Err(_)) => Err(ApiError::unavailable("the channel to that machine closed")),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(ApiError::new(
                    ErrorCode::Timeout,
                    "that machine did not answer in time",
                ))
            }
        }
    }

    fn complete(&self, id: u64, result: Result<PeerRes, PeerError>) {
        if let Some(tx) = lock(&self.pending).remove(&id) {
            let _ = tx.send(result);
        }
    }

    /// The latest state of `what` is sent when the queue has room again.
    pub(crate) fn mark_dirty(&self, what: Dirty) {
        match what {
            Dirty::Sessions => self.sessions_dirty.store(true, Ordering::SeqCst),
            Dirty::Grants => self.grants_dirty.store(true, Ordering::SeqCst),
        }
        self.dirty.notify_one();
    }

    fn close(&self) {
        lock(&self.pending).clear();
        for (_, h) in lock(&self.watching).drain() {
            h.abort();
        }
    }
}

/// A peer's text in an error, cut to a sane length.
pub(crate) fn clip(s: &str) -> String {
    let mut s: String = s.chars().filter(|c| !c.is_control()).take(300).collect();
    if s.is_empty() {
        s.push_str("(no message)");
    }
    s
}

/// A token bucket.
pub(crate) struct Bucket {
    tokens: f64,
    cap: f64,
    per_sec: f64,
    last: Instant,
}

impl Bucket {
    pub(crate) fn new(cap: f64, per_sec: f64) -> Self {
        Bucket {
            tokens: cap,
            cap,
            per_sec,
            last: Instant::now(),
        }
    }

    pub(crate) fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + now.duration_since(self.last).as_secs_f64() * self.per_sec).min(self.cap);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

enum Phase {
    /// Hello not complete; `sent` when ours went out.
    AwaitHello { sent: bool },
    /// Requests, responses and events.
    Ready,
    /// A join channel (owner side): waiting for the `JoinRequest`.
    Join { invite: smurg_proto::ids::InviteId },
    /// A join channel (owner side) whose request was offered: waiting for the joiner's
    /// `JoinConfirm` (or `JoinDecline`). Nothing is committed until then; dropping the plan (a
    /// decline, a timeout, a closed channel) gives its place back.
    JoinOffered { plan: Box<crate::join::JoinPlan> },
    /// A join channel that was answered: closes soon.
    JoinDone,
}

enum Chan {
    Idle,
    Hs {
        hs: Box<Handshake>,
        deadline: Instant,
        join: Option<smurg_proto::ids::InviteId>,
    },
    Up {
        ch: Box<Channel>,
        key: [u8; 32],
        phase: Phase,
        deadline: Option<Instant>,
    },
}

struct Actor {
    d: Arc<Daemon>,
    shared: Arc<RoomShared>,
    ws: WorkspaceId,
    me: MachineId,
    peer: MachineId,
    wtx: mpsc::Sender<Message>,
    chan: Chan,
    handle: Option<Arc<PeerHandle>>,
    out_rx: Option<mpsc::Receiver<PeerMsg>>,
    pump: Option<JoinHandle<()>>,
    state_pump: Option<JoinHandle<()>>,
    backoff: Duration,
    next_dial: Instant,
    /// The peer asked for a channel (`Connect`): dial even when it is not in the roster (yet).
    wanted: bool,
    hs_budget: Bucket,
    join_budget: Bucket,
    last_stray_close: Instant,
}

/// Runs the channel actor of `peer` until the room drops it.
pub(crate) async fn run_actor(
    d: Arc<Daemon>,
    shared: Arc<RoomShared>,
    peer: MachineId,
    wtx: mpsc::Sender<Message>,
    mut rx: mpsc::Receiver<ActorIn>,
) {
    let mut a = Actor {
        ws: shared.ws,
        me: d.machine_id(),
        d,
        shared,
        peer,
        wtx,
        chan: Chan::Idle,
        handle: None,
        out_rx: None,
        pump: None,
        state_pump: None,
        backoff: Duration::from_secs(1),
        next_dial: Instant::now(),
        wanted: false,
        hs_budget: Bucket::new(6.0, 0.5),
        join_budget: Bucket::new(4.0, 0.1),
        last_stray_close: Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now),
    };
    loop {
        let timer = a.next_timer();
        tokio::select! {
            m = rx.recv() => match m {
                None => break,
                Some(ActorIn::Frame(p)) => a.on_frame(&p).await,
                Some(ActorIn::Dial) => {
                    if matches!(a.chan, Chan::Idle) {
                        a.next_dial = Instant::now();
                    }
                }
                Some(ActorIn::RosterChanged) => a.roster_changed().await,
                Some(ActorIn::Unreachable) => {
                    if !matches!(a.chan, Chan::Idle) {
                        a.teardown(false).await;
                    }
                }
            },
            m = recv_out(&mut a.out_rx) => match m {
                Some(msg) => a.send_msg(&msg).await,
                None => a.out_rx = None,
            },
            _ = tokio::time::sleep_until(timer.into()) => a.on_timer().await,
        }
    }
    a.teardown(false).await;
}

/// The one refusal on a join channel.
fn join_refused() -> PeerMsg {
    PeerMsg::JoinRefused(PeerError::new(ErrorCode::InvalidInvite, crate::join::REFUSED))
}

async fn recv_out(rx: &mut Option<mpsc::Receiver<PeerMsg>>) -> Option<PeerMsg> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

impl Actor {
    fn should_dial(&self) -> bool {
        self.wanted || self.d.roster_lists(&self.ws, &self.peer)
    }

    fn next_timer(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(3600);
        match &self.chan {
            Chan::Idle if self.should_dial() => self.next_dial,
            Chan::Idle => far,
            Chan::Hs { deadline, .. } => *deadline,
            Chan::Up { deadline, .. } => deadline.unwrap_or(far),
        }
    }

    async fn on_timer(&mut self) {
        let now = Instant::now();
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
        let Ok(mut hs) = Handshake::initiator(self.d.keypair(), &self.ws) else {
            return;
        };
        let Ok(m1) = hs.write_message() else { return };
        self.chan = Chan::Hs {
            hs: Box::new(hs),
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
            join: None,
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
                self.respond(m, None, None).await;
            }
            Wire::JoinStart { invite_id, message } => {
                if !self.join_budget.take() || !self.d.owns(&self.ws) {
                    self.send_wire(Wire::Close).await;
                    return;
                }
                self.teardown(false).await;
                let psk = self.d.join_psk(&self.ws, &invite_id, &self.peer);
                self.respond(message, Some(psk), Some(invite_id)).await;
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
                    self.wanted = true;
                    self.backoff = Duration::from_secs(1);
                    self.dial().await;
                }
            }
        }
    }

    async fn respond(&mut self, m1: &[u8], psk: Option<[u8; 32]>, join: Option<smurg_proto::ids::InviteId>) {
        let Ok(mut hs) = Handshake::new(Side::Responder, self.d.keypair(), &self.ws, psk.as_ref()) else {
            return;
        };
        if hs.read_message(m1).is_err() {
            self.send_wire(Wire::Close).await;
            return;
        }
        let Ok(m2) = hs.write_message() else { return };
        self.chan = Chan::Hs {
            hs: Box::new(hs),
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
            join,
        };
        self.send_wire(Wire::Handshake(&m2)).await;
    }

    async fn continue_handshake(&mut self, m: &[u8]) {
        let (ok, reply, finished, join) = match &mut self.chan {
            Chan::Hs { hs, join, .. } => {
                if hs.read_message(m).is_err() {
                    (false, None, false, None)
                } else {
                    let reply = if hs.is_my_turn() {
                        Some(hs.write_message().map_err(|_| ()))
                    } else {
                        None
                    };
                    (true, reply, hs.is_finished(), *join)
                }
            }
            _ => return,
        };
        if !ok {
            // A wrong psk shows here (the joiner's last message), like any other bad handshake.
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
            Ok(ch) => self.on_up(ch, join).await,
            Err(_) => self.teardown(true).await,
        }
    }

    /// The handshake finished: check the key, then the hello (or the join request).
    async fn on_up(&mut self, mut ch: Channel, join: Option<smurg_proto::ids::InviteId>) {
        let key = ch.remote_static();
        // The relay says which machine sent the frames; the key must be that machine's.
        if MachineId::from_noise_key(&key) != self.peer {
            self.teardown(true).await;
            return;
        }
        ch.set_max_message(MAX_PRE_HELLO_MESSAGE);
        let deadline = Some(Instant::now() + HANDSHAKE_TIMEOUT * 2);
        if let Some(invite) = join {
            self.chan = Chan::Up {
                ch: Box::new(ch),
                key,
                phase: Phase::Join { invite },
                deadline,
            };
            return;
        }
        // A key the roster lists gets our hello now. An unknown key may still be a machine of a newer
        // roster: it must show that roster in its hello first, and gets nothing from us before.
        let known = self.d.roster_key_ok(&self.ws, &self.peer, &key);
        self.chan = Chan::Up {
            ch: Box::new(ch),
            key,
            phase: Phase::AwaitHello { sent: known },
            deadline,
        };
        if known && !self.send_hello().await {
            self.teardown(true).await;
        }
    }

    async fn send_hello(&mut self) -> bool {
        let Some(h) = self.d.hello_for(&self.ws, &self.peer) else {
            return false;
        };
        self.seal_and_send(&PeerMsg::Hello(h)).await
    }

    async fn seal_and_send(&mut self, msg: &PeerMsg) -> bool {
        let Chan::Up { ch, .. } = &mut self.chan else {
            return false;
        };
        let Ok(records) = ch.seal_msg(msg) else {
            return false;
        };
        for r in &records {
            if !self.send_wire(Wire::Record(r)).await {
                return false;
            }
        }
        true
    }

    async fn send_msg(&mut self, msg: &PeerMsg) {
        if !self.seal_and_send(msg).await && !matches!(self.chan, Chan::Idle) {
            // A message that cannot be sealed (too large) is dropped; a dead socket ends the room.
            if matches!(msg, PeerMsg::Req { .. } | PeerMsg::Res { .. }) {
                eprintln!("smurg daemon: a message to {} could not be sent", self.peer);
            }
        }
    }

    async fn on_record(&mut self, r: &[u8]) {
        let Chan::Up { ch, .. } = &mut self.chan else {
            // A record without a channel: the peer thinks one is up. Say it is not (at most once a
            // second: the rest of a long message that was refused must not echo a close each).
            if self.last_stray_close.elapsed() >= Duration::from_secs(1) {
                self.last_stray_close = Instant::now();
                self.send_wire(Wire::Close).await;
            }
            return;
        };
        let msg = match ch.open(r) {
            Ok(None) => return,
            Ok(Some(bytes)) => match PeerMsg::decode(&bytes) {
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
        self.on_msg(msg).await;
    }

    async fn on_msg(&mut self, msg: PeerMsg) {
        enum P {
            Await(bool),
            Ready,
            Join(smurg_proto::ids::InviteId),
            Offered,
            Done,
        }
        let (p, key) = match &self.chan {
            Chan::Up { phase, key, .. } => (
                match phase {
                    Phase::AwaitHello { sent } => P::Await(*sent),
                    Phase::Ready => P::Ready,
                    Phase::Join { invite } => P::Join(*invite),
                    Phase::JoinOffered { .. } => P::Offered,
                    Phase::JoinDone => P::Done,
                },
                *key,
            ),
            _ => return,
        };
        match (p, msg) {
            (P::Await(sent), PeerMsg::Hello(h)) => self.on_hello(h, sent, key).await,
            (P::Join(invite), PeerMsg::Join(req)) => {
                // First the offer: nothing is committed before the joiner confirms it.
                match self.d.accept_join(&self.ws, &key, &invite, req).await {
                    crate::join::OfferAnswer::Offer(offer, plan) => {
                        self.seal_and_send(&PeerMsg::JoinOffer(offer)).await;
                        if let Chan::Up { phase, deadline, .. } = &mut self.chan {
                            *phase = Phase::JoinOffered { plan };
                            *deadline = Some(Instant::now() + crate::join::JOIN_CONFIRM_WAIT);
                        }
                    }
                    crate::join::OfferAnswer::Refused => self.join_answered(&join_refused()).await,
                }
            }
            (P::Offered, PeerMsg::JoinConfirm) => {
                let plan = match &mut self.chan {
                    Chan::Up { phase, .. } => match std::mem::replace(phase, Phase::JoinDone) {
                        Phase::JoinOffered { plan } => plan,
                        _ => return,
                    },
                    _ => return,
                };
                let answer = match self.d.commit_join(&self.ws, &plan) {
                    crate::join::JoinAnswer::Accepted(acc) => PeerMsg::JoinAccepted(acc),
                    crate::join::JoinAnswer::Pending(m) => PeerMsg::JoinPending(m),
                    crate::join::JoinAnswer::Refused => join_refused(),
                };
                // The plan's place among the unconfirmed joins is given back here.
                drop(plan);
                self.join_answered(&answer).await;
                if matches!(answer, PeerMsg::JoinAccepted(_)) {
                    self.d.roster_changed(&self.ws, &[self.peer]);
                }
            }
            (P::Offered, PeerMsg::JoinDecline(why)) => {
                eprintln!(
                    "smurg daemon: the machine {} declined to join {}: {}",
                    self.peer,
                    self.ws,
                    clip(&why)
                );
                // No close in answer: the joiner has dropped the attempt and closes by itself. A close
                // sent now can arrive after that machine started its next attempt (the right link,
                // straight after a wrong one) and would be read there as a refusal.
                self.teardown(false).await;
            }
            (P::Ready, PeerMsg::Req { id, body }) => {
                if let Some(h) = &self.handle {
                    // Document messages are served here, in the order they came: a Yjs update that
                    // overtook the one it builds on would not apply.
                    if crate::files::served_in_order(&body) {
                        self.d.clone().serve_doc_now(h, id, body);
                    } else {
                        self.d.clone().spawn_serve(h.clone(), id, body);
                    }
                }
            }
            (P::Ready, PeerMsg::Res { id, result }) => {
                if let Some(h) = &self.handle {
                    h.complete(id, result);
                }
            }
            (P::Ready, PeerMsg::Ev(e)) => {
                if let Some(h) = self.handle.clone() {
                    self.on_event(&h, e).await;
                }
            }
            // Anything else breaks the protocol.
            _ => self.teardown(true).await,
        }
    }

    /// Sends the last answer on a join channel; the channel closes soon after.
    async fn join_answered(&mut self, answer: &PeerMsg) {
        self.seal_and_send(answer).await;
        if let Chan::Up { phase, deadline, .. } = &mut self.chan {
            *phase = Phase::JoinDone;
            *deadline = Some(Instant::now() + Duration::from_secs(5));
        }
    }

    async fn on_hello(&mut self, h: Hello, sent: bool, key: [u8; 32]) {
        if h.check_protocol().is_err() {
            let note = format!(
                "the machine {} speaks protocol {}, this one {}: update smurg on both",
                self.peer,
                h.protocol,
                smurg_proto::PROTOCOL
            );
            eprintln!("smurg daemon: {note}");
            self.shared.inner().last_error = Some(note);
            self.teardown(true).await;
            return;
        }
        let adopted = match self.d.offer_roster(&self.ws, &h.roster) {
            Ok(a) => a,
            Err(_) => {
                self.teardown(true).await;
                return;
            }
        };
        if !self.d.roster_key_ok(&self.ws, &self.peer, &key) || h.grants_for_you.machine != self.peer {
            self.teardown(true).await;
            if adopted {
                self.d.roster_changed(&self.ws, &[]);
            }
            return;
        }
        if !sent && !self.send_hello().await {
            self.teardown(true).await;
            return;
        }
        if let Chan::Up { ch, .. } = &mut self.chan {
            ch.set_max_message(MAX_PEER_MESSAGE);
        }
        let (out, out_rx) = mpsc::channel(OUT_QUEUE);
        let handle = Arc::new(PeerHandle {
            ws: self.ws,
            machine: self.peer,
            out,
            grants_for_me: Mutex::new(h.grants_for_you),
            sessions: Mutex::new(Vec::new()),
            features: h.features.clone(),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            outbox: Notify::new(),
            watching: Mutex::new(HashMap::new()),
            busy: Arc::new(Semaphore::new(MAX_SERVING)),
            doc_rate: Mutex::new(Bucket::new(DOC_UPDATE_BURST, DOC_UPDATES_PER_SEC)),
            awareness_rate: Mutex::new(Bucket::new(AWARENESS_BURST, AWARENESS_PER_SEC)),
            mail_rate: Mutex::new(Bucket::new(MAIL_BURST, MAIL_PER_SEC)),
            sessions_dirty: AtomicBool::new(false),
            grants_dirty: AtomicBool::new(false),
            dirty: Notify::new(),
        });
        if let Chan::Up { phase, deadline, .. } = &mut self.chan {
            *phase = Phase::Ready;
            *deadline = None;
        }
        self.backoff = Duration::from_secs(1);
        self.wanted = false;
        self.out_rx = Some(out_rx);
        self.shared.inner().peers.insert(self.peer, handle.clone());
        self.handle = Some(handle.clone());
        let local = self.d.local_sessions(&self.ws);
        if handle
            .out
            .try_send(PeerMsg::Ev(PeerEvent::Sessions(local)))
            .is_err()
        {
            handle.mark_dirty(Dirty::Sessions);
        }
        self.state_pump = Some(tokio::spawn(self.d.clone().state_pump(handle.clone())));
        self.pump = Some(tokio::spawn(self.d.clone().outbox_pump(handle)));
        self.d.publish_roster(&self.ws);
        if adopted {
            self.d.roster_changed(&self.ws, &[self.peer]);
        }
    }

    async fn on_event(&mut self, h: &Arc<PeerHandle>, e: PeerEvent) {
        match e {
            PeerEvent::Sessions(list) => {
                if list.len() > 2000 {
                    return;
                }
                let list = clean_sessions(self.peer, list);
                *lock(&h.sessions) = list.clone();
                self.d.publish_remote_sessions(&self.ws, self.peer, list);
            }
            PeerEvent::Output {
                session,
                offset,
                data,
            } => {
                self.d.remote_output(&self.ws, self.peer, session, offset, data);
            }
            PeerEvent::Roster(r) => {
                if let Ok(true) = self.d.offer_roster(&self.ws, &r) {
                    self.d.roster_changed(&self.ws, &[self.peer]);
                }
            }
            PeerEvent::Grants(g) => {
                if g.machine == self.peer {
                    *lock(&h.grants_for_me) = g;
                    self.d.publish_roster(&self.ws);
                }
            }
            PeerEvent::FilesChanged { worktree, paths } => {
                self.d.remote_files_changed(&self.ws, self.peer, worktree, paths);
            }
            PeerEvent::DocUpdate { .. }
            | PeerEvent::DocAwareness { .. }
            | PeerEvent::DocClosed { .. }
            | PeerEvent::DocConflict { .. }
            | PeerEvent::DocSaveFailed { .. }
            | PeerEvent::DocSaved { .. }
            | PeerEvent::DocReloaded { .. } => {
                self.d.remote_doc_event(&self.ws, self.peer, e);
            }
            PeerEvent::Presence(p) if p.len() <= 1000 => {
                self.d.publish(smurg_proto::local::Event::Presence(
                    smurg_proto::local::PresenceEvent {
                        workspace: self.ws,
                        machine: self.peer,
                        presence: p,
                    },
                ));
            }
            _ => {}
        }
    }

    async fn roster_changed(&mut self) {
        if matches!(
            self.chan,
            Chan::Up {
                phase: Phase::Ready,
                ..
            }
        ) && !self.d.roster_lists(&self.ws, &self.peer)
        {
            // A machine that was removed is told so before its channel closes: the signed roster
            // without it, over the channel that is still up. It sees nothing it did not know (the
            // members of a moment ago, less itself), and it stops dialing a workspace it left.
            if let Some(signed) = self.d.roster_if_removed(&self.ws, &self.peer) {
                self.seal_and_send(&PeerMsg::Ev(PeerEvent::Roster(signed))).await;
            }
            self.teardown(true).await;
        }
    }

    async fn teardown(&mut self, send_close: bool) {
        let was = !matches!(self.chan, Chan::Idle);
        // A machine the roster does not list is dialed again only when it asks again.
        self.wanted = false;
        self.chan = Chan::Idle;
        self.out_rx = None;
        if let Some(p) = self.pump.take() {
            p.abort();
        }
        if let Some(p) = self.state_pump.take() {
            p.abort();
        }
        if let Some(h) = self.handle.take() {
            self.shared.remove_peer(&self.peer, &h);
            h.close();
            self.d.peer_gone(&self.ws, self.peer);
        }
        if send_close && was {
            self.send_wire(Wire::Close).await;
        }
    }
}

impl Daemon {
    /// True when the roster of `ws` lists machine `m`.
    pub(crate) fn roster_lists(&self, ws: &WorkspaceId, m: &MachineId) -> bool {
        self.state()
            .workspaces
            .get(ws)
            .is_some_and(|w| w.roster.machine(m).is_some())
    }

    /// True when the roster lists `m` with exactly this Noise key.
    pub(crate) fn roster_key_ok(&self, ws: &WorkspaceId, m: &MachineId, key: &[u8; 32]) -> bool {
        self.state()
            .workspaces
            .get(ws)
            .and_then(|w| w.roster.machine_by_key(key).map(|x| x.machine_id == *m))
            .unwrap_or(false)
    }

    /// The signed roster, when it remembers machine `m` as removed.
    pub(crate) fn roster_if_removed(&self, ws: &WorkspaceId, m: &MachineId) -> Option<SignedRoster> {
        let st = self.state();
        let w = st.workspaces.get(ws)?;
        w.roster.is_removed(m).then(|| w.signed.clone())
    }

    /// The hello for a peer: our roster and the grant its member has here.
    pub(crate) fn hello_for(&self, ws: &WorkspaceId, peer: &MachineId) -> Option<Hello> {
        let st = self.state();
        let w = st.workspaces.get(ws)?;
        let user = w.roster.machine(peer)?.user_id.clone();
        let own = Some(&user) == w.my_user(&self.machine_id()).as_ref();
        let grant = if own {
            smurg_proto::types::Grant::OWN_MACHINE
        } else {
            self.grant_of(w, &user)
        };
        Some(Hello::new(
            w.signed.clone(),
            GrantView {
                machine: self.machine_id(),
                grant,
                own,
                // The owner's own machines read the conversations whatever the setting says.
                conversations: Some(own || self.settings().share_conversations),
            },
        ))
    }

    /// A roster from a peer: verified against the pinned key and the workspace; a higher version is
    /// taken, stored and announced (`roster` event). `Ok(true)` when it was taken.
    pub(crate) fn offer_roster(&self, ws: &WorkspaceId, signed: &SignedRoster) -> ApiResult<bool> {
        let mut st = self.state();
        let w = st
            .workspaces
            .get_mut(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let r = signed.verify_for(&w.verify_key, ws)?;
        if r.version <= w.roster.version {
            return Ok(false);
        }
        // A member the new roster drops loses every grant this machine gave them.
        let before = w.grants.len();
        w.grants.retain(|u, _| r.member(u).is_some());
        if w.grants.len() != before {
            self.save(w, crate::Save::Grants);
        }
        w.roster = r;
        w.signed = signed.clone();
        self.save(w, crate::Save::Roster);
        drop(st);
        self.publish_roster(ws);
        self.outbox_sweep(ws);
        Ok(true)
    }

    /// After the roster changed: announce it to every peer (but `except`), drop channels to machines
    /// it no longer lists, and stop the room when this machine is no longer listed.
    pub(crate) fn roster_changed(&self, ws: &WorkspaceId, except: &[MachineId]) {
        let (signed, listed, me_listed) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(ws) else { return };
            let listed: Vec<MachineId> = w.roster.machines.iter().map(|m| m.machine_id).collect();
            (
                w.signed.clone(),
                listed.clone(),
                listed.contains(&self.machine_id()),
            )
        };
        // The last roster of a workspace its owner removed lists no machine at all (section 4).
        let ended = listed.is_empty();
        // Announce only to machines the new roster lists.
        let mut skip: Vec<MachineId> = except.to_vec();
        for h in self.peer_handles(ws) {
            if !listed.contains(&h.machine) {
                skip.push(h.machine);
            }
        }
        self.broadcast_peers(ws, &PeerMsg::Ev(PeerEvent::Roster(signed)), &skip);
        self.notify_actors(ws, || ActorIn::RosterChanged);
        self.outbox_sweep(ws);
        if !me_listed {
            // Never silent: the person at this machine learns it from the inbox and `smurg status`.
            let message = if ended {
                format!(
                    "the owner of this workspace removed it from their computer: it ended for everyone. \
                     Sessions here keep running and the folder stays as it is, but nobody can reach this \
                     computer through it any more. Remove it from this computer with: smurg workspace \
                     remove {ws} --yes"
                )
            } else {
                format!(
                    "the owner of this workspace removed this computer from it. Sessions here keep running, \
                     but teammates no longer see or reach this computer, and mail from here is not \
                     delivered. To come back, ask the owner to let this computer join again and to send a \
                     new invite; or remove the workspace from this computer with: smurg workspace remove \
                     {ws} --yes"
                )
            };
            self.note_problem(ws, message);
            self.stop_room(ws);
        }
    }

    /// A channel ended: forget the peer's sessions and the terminals watched there.
    pub(crate) fn peer_gone(&self, ws: &WorkspaceId, peer: MachineId) {
        lock(&self.net.views).retain(|(w, m, _), _| !(w == ws && *m == peer));
        self.files_peer_gone(ws, peer);
        self.publish_remote_sessions(ws, peer, Vec::new());
        self.publish_roster(ws);
    }

    /// Publishes a peer's sessions to this machine's app.
    pub(crate) fn publish_remote_sessions(
        &self,
        ws: &WorkspaceId,
        peer: MachineId,
        sessions: Vec<SessionInfo>,
    ) {
        self.publish(smurg_proto::local::Event::Sessions(
            smurg_proto::local::SessionsEvent {
                workspace: *ws,
                machine: peer,
                sessions,
            },
        ));
    }

    /// Publishes the members view (roster, presence, grants).
    pub(crate) fn publish_roster(&self, ws: &WorkspaceId) {
        if let Ok(m) = self.members(*ws) {
            self.publish(smurg_proto::local::Event::Roster(
                smurg_proto::local::RosterEvent {
                    workspace: *ws,
                    roster_version: m.roster_version,
                    members: m.members,
                    removed_machines: m.removed_machines,
                    default_grant: m.default_grant,
                },
            ));
        }
    }

    /// Sends a request to another machine of a workspace.
    pub(crate) async fn peer_call(
        &self,
        ws: &WorkspaceId,
        m: &MachineId,
        body: PeerReq,
        timeout: Duration,
    ) -> ApiResult<PeerRes> {
        let h = self.peer_handle(ws, m).ok_or_else(|| self.offline_error(ws, m))?;
        h.call(body, timeout).await
    }

    /// Sends the latest `Sessions` and `Grants` to a peer whose queue was full when they changed.
    async fn state_pump(self: Arc<Self>, h: Arc<PeerHandle>) {
        loop {
            let notified = h.dirty.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if h.sessions_dirty.swap(false, Ordering::SeqCst) {
                let ev = PeerMsg::Ev(PeerEvent::Sessions(self.local_sessions(&h.ws)));
                if h.out.send(ev).await.is_err() {
                    return;
                }
            }
            if h.grants_dirty.swap(false, Ordering::SeqCst)
                && let Some(hello) = self.hello_for(&h.ws, &h.machine)
                && h.out
                    .send(PeerMsg::Ev(PeerEvent::Grants(hello.grants_for_you)))
                    .await
                    .is_err()
            {
                return;
            }
            notified.await;
        }
    }

    /// Sends the outbox mail and the task updates of one peer while its channel is up.
    async fn outbox_pump(self: Arc<Self>, h: Arc<PeerHandle>) {
        let call_timeout = Duration::from_secs(30);
        loop {
            let notified = h.outbox.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            'mail: for mail in self.outbox_for(&h.ws, &h.machine) {
                match h.call(PeerReq::Mail(mail.clone()), call_timeout).await {
                    Ok(PeerRes::MailAccepted { held }) => self.outbox_acked(&h.ws, &mail.id, h.machine, held),
                    Ok(_) => self.outbox_refused(&h.ws, &mail, h.machine, "an unexpected answer"),
                    Err(e) if permanent(e.code) => {
                        self.outbox_refused(&h.ws, &mail, h.machine, &e.to_string())
                    }
                    Err(_) => break 'mail,
                }
            }
            for (id, up) in self.task_updates_for(&h.ws, &h.machine) {
                let at = up.updated_at;
                match h.call(PeerReq::TaskUpdate(up), call_timeout).await {
                    Ok(_) => self.task_update_acked(&h.ws, &id, at),
                    Err(e) if permanent(e.code) => {
                        eprintln!("smurg daemon: the requester's machine refused an update of {id}: {e}");
                        self.task_update_acked(&h.ws, &id, at);
                    }
                    Err(_) => break,
                }
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    }
}

/// Error codes that mean "do not send this again".
fn permanent(code: ErrorCode) -> bool {
    !matches!(
        code,
        ErrorCode::Unavailable
            | ErrorCode::Timeout
            | ErrorCode::Internal
            | ErrorCode::Noise
            | ErrorCode::Framing
    )
}

/// A peer's session list with every entry it may not send dropped (and logged): another machine's
/// session, or text that fails [`SessionInfo::check`]. One bad entry never fails the whole list.
pub(crate) fn clean_sessions(peer: MachineId, list: Vec<SessionInfo>) -> Vec<SessionInfo> {
    list.into_iter()
        .filter(|s| {
            let ok = s.machine == peer && s.check().is_ok();
            if !ok {
                eprintln!(
                    "smurg daemon: dropped a session entry of {peer} with a bad name, title, folder or branch"
                );
            }
            ok
        })
        .collect()
}
