//! The local API dispatcher (section 11): authentication, the owner-only rule, and one arm for every op
//! of [`smurg_proto::local::Op`].

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::pty::AttachData;
use crate::sessions::StartReq;
use crate::state::{WorkspaceMeta, Ws, WsFiles, json_bytes};
use crate::{Daemon, Save, util, worktree};
use serde::Serialize;
use smurg_proto::Base64Bytes;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::local::*;
use smurg_proto::peer::{AttachData as PeerAttach, PeerReq, PeerRes};
use smurg_proto::roster::{Machine, Member, MemberRole, Roster, SignedRoster, generate_signing_key};
use smurg_proto::types::{AgentInfo, SessionKind, SessionStatus};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

/// One client connection's state.
pub(crate) struct Conn {
    /// The connection's id (documents it opened are keyed by it).
    pub id: crate::files::ConnId,
    pub out: mpsc::Sender<String>,
    pub closed: watch::Receiver<bool>,
    pub subs: Vec<JoinHandle<()>>,
    pub attached: HashMap<SessionId, JoinHandle<()>>,
    /// Where the connection comes from.
    pub peer: crate::server::Peer,
    /// The connections this one has on other computers of the account ([`Request::via`]), by computer.
    pub links: HashMap<MachineId, crate::own::ViaLink>,
    /// The last process check: the live `member` sessions it was made against (sorted) and the one
    /// the connecting process belongs to, if any. The decision is made per request from it.
    peer_check: Option<PeerCheck>,
}

/// What [`Conn::peer_check`] remembers: the live `member` sessions (id, pid), sorted, and the one the
/// connecting process belongs to.
type PeerCheck = (Vec<(SessionId, u32)>, Option<SessionId>);

impl Conn {
    pub fn new(out: mpsc::Sender<String>, closed: watch::Receiver<bool>, peer: crate::server::Peer) -> Self {
        Conn {
            id: crate::files::new_conn_id(),
            out,
            closed,
            subs: Vec::new(),
            attached: HashMap::new(),
            peer,
            links: HashMap::new(),
            peer_check: None,
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        for h in &self.subs {
            h.abort();
        }
        for h in self.attached.values() {
            h.abort();
        }
        for l in self.links.values() {
            l.close();
        }
    }
}

/// The answer to the owner's auth on an op that is about the caller's own session.
fn session_only(op: &str) -> ApiError {
    ApiError::bad(format!(
        "{op} is called by a session about itself (inside a session smurg started, or an agent that registered itself)"
    ))
}

/// The refusal of a people command from a process of a `member` session (section 3 rule 5).
pub(crate) fn member_refusal(op: &str) -> String {
    format!(
        "`{op}` is for the machine's owner and the owner's own agents: this session works for another member (a task from them, or a session they started)"
    )
}

fn ok<T: Serialize>(v: &T) -> ApiResult<serde_json::Value> {
    serde_json::to_value(v).map_err(|e| ApiError::internal(e.to_string()))
}

fn empty() -> ApiResult<serde_json::Value> {
    ok(&Empty {})
}

/// The response line for a result.
pub(crate) fn respond(id: RequestId, r: ApiResult<serde_json::Value>) -> String {
    let resp = match r {
        Ok(v) => Response {
            id,
            ok: true,
            result: Some(v),
            error: None,
        },
        Err(e) => Response::failure(id, e.code, e.message),
    };
    resp.to_line().unwrap_or_else(|_| {
        "{\"id\":\"\",\"ok\":false,\"error\":{\"code\":\"internal\",\"message\":\"encode\"}}\n".to_string()
    })
}

/// The timeout of a request forwarded to another machine.
pub(crate) const FORWARD_TIMEOUT: Duration = Duration::from_secs(60);

fn unexpected() -> ApiError {
    ApiError::internal("the other machine answered with something unexpected")
}

impl Daemon {
    /// The other machine a `session.transcript`, `session.prompt` or `session.prompt.drop` names, with
    /// its workspace: `None` for this machine (or when left out). A machine whose smurg does not
    /// announce the peer feature `transcript` is never asked: it could not read the request.
    fn conversation_target(
        &self,
        caller: &Caller,
        workspace: Option<WorkspaceId>,
        machine: Option<MachineId>,
    ) -> ApiResult<Option<(WorkspaceId, MachineId)>> {
        if machine.is_none_or(|m| m == self.machine_id()) {
            return Ok(None);
        }
        let ws = self.resolve_ws(caller, workspace)?;
        let Some(m) = self.remote_target(&ws, machine)? else {
            return Ok(None);
        };
        let h = self
            .peer_handle(&ws, &m)
            .ok_or_else(|| self.offline_error(&ws, &m))?;
        if !h
            .features
            .iter()
            .any(|f| f == smurg_proto::peer::FEATURE_TRANSCRIPT)
        {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "that machine runs an older smurg that does not show its agents' conversations to other \
                 members: update smurg there (smurg 0.9.3 or later)",
            ));
        }
        Ok(Some((ws, m)))
    }

    /// The workspace of a request about one session. When the owner names none: the session's own for
    /// a session of this machine, and for another machine the one workspace whose roster lists it.
    /// (The interface before 0.9.4 named none, and a daemon with two workspaces refused to show a terminal.)
    /// Everything else is [`Daemon::resolve_ws`], also what it says when the choice is still open.
    pub(crate) fn session_ws(
        &self,
        caller: &Caller,
        workspace: Option<WorkspaceId>,
        machine: Option<MachineId>,
        session: &SessionId,
    ) -> ApiResult<WorkspaceId> {
        if workspace.is_some() || caller.session().is_some() {
            return self.resolve_ws(caller, workspace);
        }
        let found = match machine {
            Some(m) if m != self.machine_id() => {
                let mut listing = self
                    .workspace_ids()
                    .into_iter()
                    .filter(|w| self.roster_lists(w, &m));
                match (listing.next(), listing.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            }
            _ => self.session(session).map(|s| s.workspace),
        };
        self.resolve_ws(caller, found)
    }

    /// The other machine an op names: `None` for this machine (or when left out). A machine the
    /// roster does not list is `not_found`.
    pub(crate) fn remote_target(
        &self,
        ws: &WorkspaceId,
        m: Option<MachineId>,
    ) -> ApiResult<Option<MachineId>> {
        match m {
            Some(m) if m != self.machine_id() => {
                if self.roster_lists(ws, &m) {
                    Ok(Some(m))
                } else {
                    Err(ApiError::not_found(format!("no machine {m} in this workspace")))
                }
            }
            _ => Ok(None),
        }
    }
}

/// The workspace of an event; none for the events that belong to no workspace.
fn event_ws(ev: &Event) -> Option<WorkspaceId> {
    Some(match ev {
        Event::Sessions(e) => e.workspace,
        Event::Output(e) => e.workspace,
        Event::Roster(e) => e.workspace,
        Event::Presence(e) => e.workspace,
        Event::Inbox(e) => e.workspace,
        Event::Mail(e) => e.workspace,
        Event::Tasks(e) => e.workspace,
        Event::Files(e) => e.workspace,
        Event::Doc(e) => e.workspace,
        Event::Computers(_) | Event::Via(_) => return None,
    })
}

impl Daemon {
    fn authenticate(&self, auth: &Auth, op: &Op) -> ApiResult<Caller> {
        if !op.auth().permits(auth) {
            return Err(ApiError::new(
                ErrorCode::OwnerOnly,
                format!("{} needs the owner token: a session's auth was given", op.name()),
            ));
        }
        match auth {
            Auth::Owner { owner } => {
                if util::secret_eq(owner, self.owner_token()) {
                    Ok(Caller::Owner)
                } else {
                    Err(ApiError::new(ErrorCode::Unauthorized, "wrong owner token"))
                }
            }
            Auth::Session { session, token } => match self.session(session) {
                Some(s) if s.token_matches(token) && !s.pty.has_exited() => Ok(Caller::Session(s)),
                _ => Err(ApiError::new(
                    ErrorCode::Unauthorized,
                    "unknown session or wrong session token",
                )),
            },
        }
    }

    /// The caller of a request that another computer of the owner's account sent over the channel
    /// between them (section 6a). It runs as the owner's, without a token: the channel is the proof.
    /// Checked for every request, so a computer that is no longer let in is refused at once.
    fn own_caller(&self, from: &MachineId, auth: &Auth, op: &Op) -> ApiResult<Caller> {
        if !matches!(auth, Auth::Owner { .. }) {
            return Err(ApiError::new(
                ErrorCode::Unauthorized,
                "a request from another computer runs as the owner's: a session's auth was given",
            ));
        }
        let me = self.machine_name();
        // Only over a channel that is up now, in the room of the account logged in now: a request that
        // was still queued when the channel closed, or when the login ended or changed, is not run.
        if !self.own_channel_is_up(from) {
            return Err(ApiError::unavailable(format!(
                "the channel between {me} and this computer closed"
            )));
        }
        match self.own_access(from) {
            smurg_proto::own::OwnAccess::Allowed => {}
            other => {
                return Err(ApiError::forbidden(match other {
                    smurg_proto::own::OwnAccess::Blocked => format!("{me} has blocked this computer"),
                    smurg_proto::own::OwnAccess::Off => format!("{me} lets no other computer in"),
                    _ => format!("{me} waits for its owner's word before it lets this computer in"),
                }));
            }
        }
        if crate::own::remote_refuses(op) {
            return Err(ApiError::forbidden(format!(
                "`{}` is not done for another computer: do it on {me} itself",
                op.name()
            )));
        }
        Ok(Caller::Owner)
    }

    /// The owner's auth of a request with [`Request::via`], checked on this computer before the
    /// request is handed on: the owner token, and the process check of [`Daemon::check_process`].
    pub(crate) async fn authorize_owner(&self, conn: &mut Conn, auth: &Auth, op: &Op) -> ApiResult<()> {
        let Auth::Owner { owner } = auth else {
            return Err(ApiError::new(
                ErrorCode::OwnerOnly,
                "a request for another computer of the account needs the owner token: a session's auth was given",
            ));
        };
        if !util::secret_eq(owner, self.owner_token()) {
            return Err(ApiError::new(ErrorCode::Unauthorized, "wrong owner token"));
        }
        self.check_process(conn, auth, op).await
    }

    /// Handles one request. Returns the response line, or `None` when the op answers by itself later
    /// (a waiting `mail.check`) or has already queued its answer (attach, subscribe, stop).
    pub(crate) async fn dispatch(self: &Arc<Self>, conn: &mut Conn, req: Request) -> Option<String> {
        let Request { id, op, auth, via: _ } = req;
        let caller = if let crate::server::Peer::Own(from) = conn.peer {
            match self.own_caller(&from, &auth, &op) {
                Ok(c) => c,
                Err(e) => return Some(respond(id, Err(e))),
            }
        } else {
            if let Auth::Session { session, .. } = &auth {
                self.wait_pending(session).await;
            }
            let caller = match self.authenticate(&auth, &op) {
                Ok(c) => c,
                Err(e) => return Some(respond(id, Err(e))),
            };
            if let Err(e) = self.check_process(conn, &auth, &op).await {
                return Some(respond(id, Err(e)));
            }
            caller
        };
        // A registered session has no terminal whose output shows that it lives: its `smurg` commands
        // and hooks do. A command (not a hook) means that it is in a turn. `session.me` does not: the
        // plugin's `hook wait` asks it between turns.
        if let Caller::Session(s) = &caller
            && s.pty.is_detached()
        {
            crate::lock(&s.meta).last_active = std::time::Instant::now();
            if !matches!(
                op,
                Op::Hook(_) | Op::SessionWait(_) | Op::SessionLeave(_) | Op::SessionMe(_)
            ) {
                self.set_status(s, SessionStatus::Working);
            }
        }
        match op {
            Op::SessionWait(p) => {
                let Caller::Session(s) = caller else {
                    return Some(respond(id, Err(session_only("session.wait"))));
                };
                let d = self.clone();
                let out = conn.out.clone();
                let closed = conn.closed.clone();
                tokio::spawn(async move {
                    let r = d.session_wait(&s, p, closed).await.and_then(|w| ok(&w));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            Op::MailCheck(p) if p.wait => {
                let d = self.clone();
                let out = conn.out.clone();
                let closed = conn.closed.clone();
                tokio::spawn(async move {
                    let r = d.mail_check(&caller, p, closed).await.and_then(|v| ok(&v));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            // These two wait for a person (in the browser, or the owner's approval), up to minutes. The
            // requests after them on this connection (the interface has only one), above all `login.cancel`,
            // must not wait for them.
            Op::LoginWait(p) => {
                // The wait takes its place now, in the order of this connection's requests.
                let wait = self.login_wait(p);
                let out = conn.out.clone();
                tokio::spawn(async move {
                    let r = wait.await.and_then(|v| ok(&v));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            Op::Join(p) => {
                let d = self.clone();
                let out = conn.out.clone();
                tokio::spawn(async move {
                    let r = match d.join_link(&p.link).await {
                        Ok(link) => d.join(JoinParams { link, ..p }).await,
                        Err(e) => Err(e),
                    };
                    let r = r.and_then(|v| ok(&v));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            // Not tied to the connection: a closed connection does not stop a join half way.
            Op::JoinStart(p) => {
                let d = self.clone();
                let out = conn.out.clone();
                tokio::spawn(async move {
                    let r = match d.join_link(&p.link).await {
                        Ok(link) => d.join_start(JoinStartParams { link, ..p }).await,
                        Err(e) => Err(e),
                    };
                    let r = r.and_then(|v| ok(&v));
                    let _ = out.send(respond(id, r)).await;
                });
                None
            }
            Op::SessionAttach(p) => match self.attach(conn, &id, p).await {
                Ok(()) => None,
                Err(e) => Some(respond(id, Err(e))),
            },
            Op::Subscribe(p) => {
                if let Some(w) = &p.workspace
                    && !self.state().workspaces.contains_key(w)
                {
                    return Some(respond(
                        id,
                        Err(ApiError::new(ErrorCode::NoWorkspace, "no such workspace")),
                    ));
                }
                let _ = conn.out.send(respond(id, empty())).await;
                self.subscribe(conn, p.workspace, p.topics.into_iter().collect());
                None
            }
            Op::Stop(_) => {
                // Only a stop the owner asked for removes the marker of a daemon started in the
                // background: after a SIGTERM (a restart of the computer) or a crash the plugin
                // starts it again.
                let _ = std::fs::remove_file(self.paths().daemon_started());
                let _ = conn.out.send(respond(id, empty())).await;
                self.request_stop();
                None
            }
            op @ (Op::DocOpen(_)
            | Op::DocSync(_)
            | Op::DocUpdate(_)
            | Op::DocClose(_)
            | Op::DocAwareness(_)) => {
                self.doc_op(conn, &caller, id, op).await;
                None
            }
            op => {
                let r = self.run_op(conn, &caller, &id, op).await;
                Some(respond(id, r))
            }
        }
    }

    /// Defence in depth (see [`crate::peercred`], section 3 rule 5): on the Unix socket, an owner-auth
    /// request from a process of a live `member` session is refused (`owner_only`), and so is a session
    /// auth used from a process of a live `member` session other than that session itself
    /// (`unauthorized`). Nothing is restricted while no `member` session runs.
    async fn check_process(&self, conn: &mut Conn, auth: &Auth, op: &Op) -> ApiResult<()> {
        let crate::server::Peer::Local(pid) = conn.peer else {
            return Ok(());
        };
        let own = match auth {
            Auth::Session { session, .. } => Some(*session),
            Auth::Owner { .. } => None,
        };
        let mut members: Vec<(SessionId, u32)> = self
            .all_sessions()
            .iter()
            .filter(|s| s.standing() == Standing::Member && !s.pty.has_exited())
            .filter(|s| Some(s.id) != own)
            .filter_map(|s| Some((s.id, s.pty.pid()?)))
            .collect();
        if members.is_empty() {
            return Ok(());
        }
        members.sort_unstable();
        let found = match (&conn.peer_check, pid) {
            // A process that cannot be told counts as a member session's.
            (_, None) => Some(members[0].0),
            (Some((list, found)), _) if *list == members => *found,
            (_, Some(pid)) => {
                let list = members.clone();
                // One lookup of the process (one `ps` snapshot on macOS) for every member session.
                let found = tokio::task::spawn_blocking(move || crate::peercred::which_session(pid, &list))
                    .await
                    .unwrap_or(Some(members[0].0));
                conn.peer_check = Some((members, found));
                found
            }
        };
        if found.is_none() {
            return Ok(());
        }
        Err(match auth {
            Auth::Owner { .. } => ApiError::new(ErrorCode::OwnerOnly, member_refusal(op.name())),
            Auth::Session { .. } => ApiError::new(
                ErrorCode::Unauthorized,
                "this session's token was used from a process of another session",
            ),
        })
    }

    async fn attach(
        self: &Arc<Self>,
        conn: &mut Conn,
        id: &RequestId,
        p: SessionAttachParams,
    ) -> ApiResult<()> {
        let ws = self.session_ws(&Caller::Owner, p.workspace, p.machine, &p.session)?;
        if let Some(m) = self.remote_target(&ws, p.machine)? {
            return self
                .attach_remote(conn, id, ws, m, p.session, p.have_offset)
                .await;
        }
        let s = self
            .session(&p.session)
            .filter(|s| s.workspace == ws)
            .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
        let (info, data, mut rx) = self.attach_local(&s.id, p.have_offset)?;
        let view = match data {
            AttachData::Snapshot {
                screen,
                next_offset,
                cols,
                rows,
            } => AttachView::Snapshot {
                screen: Base64Bytes::new(screen),
                next_offset,
                cols,
                rows,
            },
            AttachData::Tail { from_offset, data } => AttachView::Tail {
                from_offset,
                data: Base64Bytes::new(data),
            },
        };
        let _ = conn
            .out
            .send(respond(
                id.clone(),
                ok(&SessionAttachResult {
                    session: info,
                    data: view,
                }),
            ))
            .await;
        let out = conn.out.clone();
        let machine = self.machine_id();
        let session = s.id;
        let h = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(chunk) => {
                        let ev = Event::Output(OutputEvent {
                            workspace: ws,
                            machine,
                            session,
                            offset: chunk.offset,
                            data: Base64Bytes::new(chunk.data.clone()),
                        });
                        let Ok(line) = ev.to_line() else { continue };
                        if out.send(line).await.is_err() {
                            break;
                        }
                    }
                    // A slow viewer misses output; it sees the gap in the offsets and attaches again
                    // with `have_offset`.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(old) = conn.attached.insert(session, h) {
            old.abort();
        }
        Ok(())
    }

    /// Watches a terminal of another machine: `Attach` over the channel, then that machine's `Output`
    /// events. Chunks that repeat what this viewer already has are cut; a gap is passed on (the viewer
    /// attaches again with `have_offset`).
    async fn attach_remote(
        self: &Arc<Self>,
        conn: &mut Conn,
        id: &RequestId,
        ws: WorkspaceId,
        m: MachineId,
        session: SessionId,
        have_offset: Option<u64>,
    ) -> ApiResult<()> {
        let rx = self.remote_view(ws, m, session);
        let res = self
            .peer_call(&ws, &m, PeerReq::Attach { session, have_offset }, FORWARD_TIMEOUT)
            .await;
        let data = match res {
            Ok(PeerRes::Attached(d)) => d,
            Ok(_) => {
                drop(rx);
                self.remote_view_left(ws, m, session);
                return Err(unexpected());
            }
            Err(e) => {
                drop(rx);
                self.remote_view_left(ws, m, session);
                return Err(e);
            }
        };
        let info = self.remote_session_info(&ws, &m, &session).await?;
        let (view, mut expected) = match data {
            PeerAttach::Snapshot {
                screen,
                next_offset,
                cols,
                rows,
            } => (
                AttachView::Snapshot {
                    screen: Base64Bytes::new(screen),
                    next_offset,
                    cols,
                    rows,
                },
                next_offset,
            ),
            PeerAttach::Tail { from_offset, data } => {
                let next = from_offset + data.len() as u64;
                (
                    AttachView::Tail {
                        from_offset,
                        data: Base64Bytes::new(data),
                    },
                    next,
                )
            }
        };
        let _ = conn
            .out
            .send(respond(
                id.clone(),
                ok(&SessionAttachResult {
                    session: info,
                    data: view,
                }),
            ))
            .await;
        let out = conn.out.clone();
        // The viewer's receiver lives in a guard: when the task ends or is aborted (detach, the
        // connection closes) the receiver is dropped first, then the peer is told when it was the
        // last viewer.
        struct Viewer {
            rx: Option<broadcast::Receiver<Arc<crate::pty::Chunk>>>,
            d: Arc<Daemon>,
            key: (WorkspaceId, MachineId, SessionId),
        }
        impl Drop for Viewer {
            fn drop(&mut self) {
                self.rx.take();
                let (w, m, s) = self.key;
                self.d.remote_view_left(w, m, s);
            }
        }
        let mut viewer = Viewer {
            rx: Some(rx),
            d: self.clone(),
            key: (ws, m, session),
        };
        let h = tokio::spawn(async move {
            while let Some(rx) = viewer.rx.as_mut() {
                match rx.recv().await {
                    Ok(chunk) => {
                        let end = chunk.offset + chunk.data.len() as u64;
                        if end <= expected {
                            continue;
                        }
                        let skip = expected.saturating_sub(chunk.offset) as usize;
                        let data = chunk.data[skip.min(chunk.data.len())..].to_vec();
                        let offset = chunk.offset.max(expected);
                        expected = end;
                        let ev = Event::Output(OutputEvent {
                            workspace: ws,
                            machine: m,
                            session,
                            offset,
                            data: Base64Bytes::new(data),
                        });
                        let Ok(line) = ev.to_line() else { continue };
                        if out.send(line).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            drop(viewer);
        });
        if let Some(old) = conn.attached.insert(session, h) {
            old.abort();
        }
        Ok(())
    }

    /// A remote session's info: from the peer's last `Sessions` event, or asked for.
    async fn remote_session_info(
        &self,
        ws: &WorkspaceId,
        m: &MachineId,
        s: &SessionId,
    ) -> ApiResult<smurg_proto::types::SessionInfo> {
        if let Some(h) = self.peer_handle(ws, m)
            && let Some(i) = crate::lock(&h.sessions).iter().find(|i| &i.id == s)
        {
            return Ok(i.clone());
        }
        match self
            .peer_call(ws, m, PeerReq::ListSessions, FORWARD_TIMEOUT)
            .await?
        {
            PeerRes::Sessions(list) => crate::peers::clean_sessions(*m, list)
                .into_iter()
                .find(|i| &i.id == s && &i.machine == m)
                .ok_or_else(|| ApiError::not_found("no such session on that machine")),
            _ => Err(unexpected()),
        }
    }

    fn subscribe(&self, conn: &mut Conn, ws: Option<WorkspaceId>, topics: HashSet<Topic>) {
        let mut rx = self.subscribe_events();
        let out = conn.out.clone();
        let h = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        // Output goes to the connections that attached the session.
                        let Some(topic) = ev.topic() else { continue };
                        if topic == Topic::Output || !topics.contains(&topic) {
                            continue;
                        }
                        // An event of no workspace (the account's computers) passes every filter.
                        if let (Some(w), Some(of)) = (ws, event_ws(&ev))
                            && w != of
                        {
                            continue;
                        }
                        let Ok(line) = ev.to_line() else { continue };
                        if out.send(line).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        conn.subs.push(h);
    }

    async fn run_op(
        self: &Arc<Self>,
        conn: &mut Conn,
        caller: &Caller,
        rid: &RequestId,
        op: Op,
    ) -> ApiResult<serde_json::Value> {
        match op {
            Op::Status(_) => ok(&self.status()),
            Op::Stop(_)
            | Op::Subscribe(_)
            | Op::SessionAttach(_)
            | Op::LoginWait(_)
            | Op::Join(_)
            | Op::JoinStart(_) => empty(),
            Op::LoginStart(p) => ok(&self.login_start(p).await?),
            Op::LoginCancel(_) => {
                self.login_cancel();
                empty()
            }
            Op::LoginDev(p) => ok(&self.login_dev(p).await?),
            Op::LoginLogout(_) => {
                self.logout().await?;
                empty()
            }
            Op::WorkspaceCreate(p) => {
                let r = self.workspace_create(p).await?;
                if self.state().credentials.is_some() {
                    if let Err(e) = self.claim_workspace(&r.workspace.id).await {
                        self.claim_failed(&r.workspace.id, &e);
                    } else if let Err(e) = self.code_new(r.workspace.id).await {
                        // A relay without codes, or a moment offline: `smurg code` makes one later.
                        eprintln!("smurg daemon: the workspace has no code yet: {e}");
                    }
                    self.ensure_room(r.workspace.id);
                }
                ok(&r)
            }
            Op::WorkspaceList(_) => ok(&WorkspaceListResult {
                workspaces: self.workspace_infos(),
            }),
            Op::WorkspaceRemove(p) => ok(&self.workspace_remove(p).await?),
            Op::InviteCreate(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.invite_create(ws, p)?)
            }
            Op::InviteList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.invite_list(ws)?)
            }
            Op::InviteRevoke(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                self.invite_revoke(ws, p.invite_id)?;
                empty()
            }
            Op::CodeGet(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.code_get(ws)?)
            }
            Op::CodeNew(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.code_new(ws).await?)
            }
            Op::CodeOff(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.code_off(ws).await?)
            }
            Op::PlanGet(p) => ok(&self.plan_get(&p).await?),
            Op::MemberRemove(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.member_remove(ws, &p.member)?)
            }
            Op::MachineRemove(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.machine_remove(ws, &p.machine)?)
            }
            Op::Members(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.members(ws)?)
            }
            Op::GrantSet(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.grant_set(ws, p)?)
            }
            Op::GrantDefault(p) => ok(&self.grant_default(p)?),
            Op::SettingsSet(p) => ok(&self.settings_set(p)?),
            Op::ComputerAllow(p) => ok(&self.computer_decide(&p.machine, crate::state::Decision::Allowed)?),
            Op::ComputerForget(p) => ok(&self.computer_forget(&p.machine)?),
            Op::ComputerBlock(p) => ok(&self.computer_decide(&p.machine, crate::state::Decision::Blocked)?),
            Op::ComputerLeave(p) => {
                if let Some(l) = conn.links.remove(&p.machine) {
                    l.close();
                }
                empty()
            }
            Op::InboxList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.inbox_list(ws)?)
            }
            Op::InboxAnswer(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                self.inbox_answer(ws, p).await?;
                empty()
            }
            Op::InboxShow(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.inbox_show(ws, p)?)
            }
            Op::MachineForgive(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.machine_forgive(ws, &p.machine)?)
            }
            Op::SessionStart(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    if p.prompt.is_some() {
                        return Err(ApiError::bad(
                            "a first prompt is for sessions on this machine only",
                        ));
                    }
                    // An older machine would start a Claude Code in the place of another agent.
                    let other_agent = p.kind == SessionKind::Claude
                        && p.agent
                            .is_some_and(|a| a != smurg_proto::types::AgentKind::Claude);
                    let knows_agents = self
                        .peer_handle(&ws, &m)
                        .is_some_and(|h| h.features.iter().any(|f| f == smurg_proto::peer::FEATURE_AGENTS));
                    if other_agent && !knows_agents {
                        return Err(ApiError::bad(format!(
                            "that machine runs an older smurg that starts only Claude Code: update smurg there to start {} on it",
                            smurg_proto::types::AgentKind::or_claude(p.agent).label()
                        )));
                    }
                    let req = PeerReq::StartSession {
                        kind: p.kind,
                        // As asked: a Claude Code that is named is one there too, and no agent named
                        // is that machine's default. An older machine knows no agent but Claude Code.
                        agent: p.agent.filter(|_| knows_agents),
                        cwd_worktree: p.worktree,
                        title: p.title,
                        name: p.name,
                    };
                    return match self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await? {
                        PeerRes::Session(info) if info.machine == m && info.check().is_ok() => {
                            ok(&SessionResult { session: info })
                        }
                        _ => Err(unexpected()),
                    };
                }
                let s = self
                    .start_session(StartReq {
                        ws,
                        kind: p.kind,
                        agent: p.agent,
                        name: p.name,
                        worktree: p.worktree,
                        title: p.title,
                        prompt: p.prompt,
                        cols: p.cols,
                        rows: p.rows,
                        task: None,
                        // A session the owner starts is the owner's own.
                        standing: Standing::Owner,
                    })
                    .await?;
                ok(&SessionResult { session: s.info() })
            }
            Op::SessionList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    return match self
                        .peer_call(&ws, &m, PeerReq::ListSessions, FORWARD_TIMEOUT)
                        .await?
                    {
                        PeerRes::Sessions(sessions) => {
                            let sessions = crate::peers::clean_sessions(m, sessions);
                            if let Some(h) = self.peer_handle(&ws, &m) {
                                *crate::lock(&h.sessions) = sessions.clone();
                            }
                            ok(&SessionListResult { machine: m, sessions })
                        }
                        _ => Err(unexpected()),
                    };
                }
                ok(&SessionListResult {
                    machine: self.machine_id(),
                    sessions: self.local_sessions(&ws),
                })
            }
            Op::SessionDetach(p) => {
                if let Some(h) = conn.attached.remove(&p.session) {
                    h.abort();
                }
                empty()
            }
            Op::SessionInput(p) => {
                let ws = self.session_ws(caller, p.workspace, p.machine, &p.session)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::Input {
                        session: p.session,
                        data: p.data.into_inner(),
                    };
                    self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await?;
                    return empty();
                }
                let s = self
                    .session(&p.session)
                    .filter(|s| s.workspace == ws)
                    .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
                self.type_input(&s, p.data.into_inner())?;
                empty()
            }
            Op::SessionResize(p) => {
                let s = self
                    .session(&p.session)
                    .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
                if s.pty.has_exited() {
                    return Err(ApiError::conflict("the session has exited"));
                }
                self.resize_session(&s, p.cols, p.rows)?;
                empty()
            }
            Op::SessionClose(p) => ok(&self.session_close(caller, p).await?),
            Op::SessionRegister(p) => ok(&self.register_external(p).await?),
            Op::SessionTranscript(p) => {
                if let Some((ws, m)) = self.conversation_target(caller, p.workspace, p.machine)? {
                    let req = PeerReq::Transcript {
                        session: p.session,
                        after: p.after,
                    };
                    return match self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await? {
                        PeerRes::Transcript(r) => ok(&crate::transcript::checked_remote(r)),
                        _ => Err(unexpected()),
                    };
                }
                ok(&self.session_transcript(p).await?)
            }
            Op::SessionPrompt(p) => {
                if let Some((ws, m)) = self.conversation_target(caller, p.workspace, p.machine)? {
                    let req = PeerReq::Prompt {
                        session: p.session,
                        text: p.text,
                    };
                    return match self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await? {
                        PeerRes::Prompts(r) => ok(&crate::transcript::checked_prompts(r)),
                        _ => Err(unexpected()),
                    };
                }
                ok(&self.session_prompt(&p.session, &p.text, None)?)
            }
            Op::SessionPromptDrop(p) => {
                if let Some((ws, m)) = self.conversation_target(caller, p.workspace, p.machine)? {
                    let req = PeerReq::PromptDrop {
                        session: p.session,
                        id: p.id,
                    };
                    return match self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await? {
                        PeerRes::Prompts(r) => ok(&crate::transcript::checked_prompts(r)),
                        _ => Err(unexpected()),
                    };
                }
                ok(&self.session_prompt_drop(&p.session, p.id, None)?)
            }
            Op::SessionMe(_) => {
                let Caller::Session(s) = caller else {
                    return Err(session_only("session.me"));
                };
                let info = s.info();
                let (member, email) = {
                    let st = self.state();
                    st.workspaces
                        .get(&s.workspace)
                        .map(|w| {
                            let me = w.my_user(&self.machine_id()).unwrap_or_else(crate::local_user);
                            (w.member_name(&me), w.member_email(&me))
                        })
                        .unwrap_or_default()
                };
                ok(&SessionMeResult {
                    address: self.address_text(&s.workspace, &info.name),
                    member,
                    email,
                    session: info,
                    workspace: s.workspace,
                    hooks: crate::lock(&s.meta).last_hook.is_some(),
                    standing: Some(s.standing()),
                })
            }
            Op::SessionLeave(_) => {
                let Caller::Session(s) = caller else {
                    return Err(session_only("session.leave"));
                };
                if !s.pty.is_detached() {
                    return Err(ApiError::forbidden(
                        "smurg started this session: it ends when its program exits; only an agent that registered itself leaves",
                    ));
                }
                // The plugin does not register this Claude Code again by itself, and its notice does
                // not say it will (`run/left/<pid>`, also after a restart of the daemon).
                {
                    let mut st = self.state();
                    if let Some(ws) = st.workspaces.get_mut(&s.workspace)
                        && let Some(r) = ws.sessions.iter_mut().find(|r| r.info.id == s.id)
                    {
                        r.left = true;
                        let claude_pid = r.claude_pid;
                        self.save(ws, Save::Sessions);
                        if let Some(pid) = claude_pid {
                            self.mark_left(pid);
                        }
                    }
                }
                s.pty.end_detached();
                empty()
            }
            Op::SessionWait(_) => Err(ApiError::internal("session.wait is answered in dispatch")),
            Op::Agents(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                ok(&self.agents(ws)?)
            }
            Op::MailSend(p) => ok(&self.mail_send(caller, rid, p)?),
            Op::MailCheck(p) => ok(&self.mail_check(caller, p, conn.closed.clone()).await?),
            Op::MailReply(p) => ok(&self.mail_reply(caller, rid, p)?),
            Op::MailAck(p) => {
                self.mail_ack(caller, p)?;
                empty()
            }
            Op::MailList(p) => ok(&self.mail_list(caller, p)?),
            Op::TaskStart(p) => ok(&self.task_start(caller, rid, p).await?),
            Op::TaskList(p) => ok(&self.task_list(caller, p)?),
            Op::TaskShow(p) => ok(&self.task_show(caller, p)?),
            Op::TaskDone(p) => ok(&self.task_done(caller, p)?),
            Op::WorktreeList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    return match self
                        .peer_call(&ws, &m, PeerReq::WorktreeList, FORWARD_TIMEOUT)
                        .await?
                    {
                        PeerRes::Worktrees(worktrees) => ok(&WorktreeListResult { worktrees }),
                        _ => Err(unexpected()),
                    };
                }
                let folder = self.ws_folder(caller, p.workspace)?;
                ok(&WorktreeListResult {
                    worktrees: worktree::list(&folder).await?,
                })
            }
            Op::WorktreeCreate(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::WorktreeCreate { name: p.name };
                    return match self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await? {
                        PeerRes::Worktree(worktree) => ok(&WorktreeResult { worktree }),
                        _ => Err(unexpected()),
                    };
                }
                let folder = self.ws_folder(caller, p.workspace)?;
                let worktree = worktree::create(&folder, &p.name).await?;
                self.files_roots_changed(&ws).await;
                ok(&WorktreeResult { worktree })
            }
            Op::WorktreeRemove(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::WorktreeRemove {
                        name: p.name,
                        force: p.force,
                    };
                    self.peer_call(&ws, &m, req, FORWARD_TIMEOUT).await?;
                    return empty();
                }
                let folder = self.ws_folder(caller, p.workspace)?;
                self.worktree_in_use(&ws, &p.name, p.force).await?;
                worktree::remove(&folder, &p.name, p.force).await?;
                self.files_roots_changed(&ws).await;
                empty()
            }
            op @ (Op::FilesList(_)
            | Op::FilesRead(_)
            | Op::FilesWrite(_)
            | Op::FilesCreate(_)
            | Op::FilesRename(_)
            | Op::FilesDelete(_)) => self.files_op(caller, op).await,
            Op::DocOpen(_) | Op::DocSync(_) | Op::DocUpdate(_) | Op::DocClose(_) | Op::DocAwareness(_) => {
                Err(ApiError::internal("doc ops answer by themselves"))
            }
            Op::Hook(p) => match caller.session() {
                Some(s) => ok(&self.hook(s, p)),
                None => Err(ApiError::bad("the hook op needs a session auth")),
            },
        }
    }

    fn ws_folder(&self, caller: &Caller, ws: Option<WorkspaceId>) -> ApiResult<std::path::PathBuf> {
        let ws = self.resolve_ws(caller, ws)?;
        self.state()
            .workspaces
            .get(&ws)
            .map(|w| w.meta.folder.clone())
            .ok_or_else(|| ApiError::not_found("no such workspace"))
    }

    fn workspace_infos(&self) -> Vec<WorkspaceInfo> {
        let ids: Vec<WorkspaceId> = self.workspace_ids();
        let online: HashMap<WorkspaceId, bool> = ids.iter().map(|w| (*w, self.is_online(w))).collect();
        let last_errors: HashMap<WorkspaceId, String> = ids
            .iter()
            .filter_map(|w| {
                self.room(w)
                    .and_then(|r| r.inner().last_error.clone())
                    .map(|e| (*w, e))
            })
            .collect();
        let unshared: Vec<WorkspaceId> = ids
            .iter()
            .filter(|w| self.room(w).is_some_and(|r| r.inner().unshared))
            .copied()
            .collect();
        let st = self.state();
        let mut v: Vec<WorkspaceInfo> = st
            .workspaces
            .values()
            .map(|w| {
                let mut i = w.info(
                    online.get(&w.meta.id).copied().unwrap_or(false),
                    &self.machine_id(),
                );
                i.unshared = !i.online && unshared.contains(&w.meta.id);
                if let Some(e) = last_errors.get(&w.meta.id)
                    && !i.online
                {
                    i.problems.push(format!("relay: {e}"));
                }
                i
            })
            .collect();
        v.extend(st.damaged.values().map(|d| d.info()));
        v
    }

    fn status(&self) -> StatusResult {
        // One lock at a time: a guard held in a struct literal would deadlock `workspace_infos`.
        let account = self.state().credentials.as_ref().map(|c| c.account.clone());
        let workspaces = self.workspace_infos();
        let settings = self.settings();
        let mut problems = Vec::new();
        if settings.grant_default == smurg_proto::types::Grant::CLOSED
            && self.state().workspaces.values().any(|w| w.grants_damaged)
        {
            problems.push(
                "a grants.json was damaged: every member without a grant of their own is viewer with mail: ask on this machine until you open it again (smurg grant --default --mail allow)"
                    .to_string(),
            );
        }
        problems.extend(self.own_problem());
        let (computers_online, computers_error) = self.own_room_state();
        let log = self.paths().daemon_log();
        StatusResult {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: smurg_proto::PROTOCOL,
            machine_id: self.machine_id(),
            machine_name: self.machine_name().to_string(),
            account,
            workspaces,
            pid: std::process::id(),
            api: LOCAL_API,
            default_grant: settings.grant_default,
            auto_register: settings.auto_register,
            approve_messages: settings.approve_messages,
            share_conversations: settings.share_conversations,
            agents: self.agents_found(),
            default_agent: settings.default_agent,
            login: self.login_pending(),
            login_error: self.login_error(),
            joins: self.joins_pending(),
            problems,
            log: log.exists().then(|| log.to_string_lossy().into_owned()),
            own_computers: settings.own_computers,
            computers: self.computers_view(),
            computers_online,
            computers_error,
        }
    }

    /// Every agent of every reachable machine. `held` says whether mail from this machine's member to
    /// it waits for that machine owner's allow (from the grant view that machine sent).
    fn agents(&self, ws: WorkspaceId) -> ApiResult<AgentsResult> {
        let peers = self.peer_handles(&ws);
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let me = w.my_user(&self.machine_id()).unwrap_or_else(crate::local_user);
        let member = w.member_name(&me);
        let live = |r: &smurg_proto::types::SessionInfo| {
            r.kind == SessionKind::Claude && r.status != SessionStatus::Exited
        };
        let mut agents: Vec<AgentInfo> = w
            .sessions
            .iter()
            .filter(|r| live(&r.info))
            .map(|r| AgentInfo {
                address: self.agent_address(w, &r.info.name),
                member: member.clone(),
                user_id: me.clone(),
                own: true,
                machine_name: self.name_in(w),
                online: true,
                session: r.info.clone(),
                held: false,
            })
            .collect();
        for h in peers {
            let Some(m) = w.roster.machine(&h.machine) else {
                continue;
            };
            let gv = *crate::lock(&h.grants_for_me);
            let held = !gv.own && gv.grant.mail_delivery() == smurg_proto::types::Delivery::Hold;
            let sessions = crate::lock(&h.sessions).clone();
            for s in sessions.into_iter().filter(|s| live(s)) {
                agents.push(AgentInfo {
                    address: smurg_proto::types::Address::Agent {
                        machine: m.name.clone(),
                        session: s.name.clone(),
                    },
                    member: w.member_name(&m.user_id),
                    own: m.user_id == me,
                    user_id: m.user_id.clone(),
                    machine_name: m.name.clone(),
                    online: true,
                    session: s,
                    held,
                });
            }
        }
        Ok(AgentsResult { agents })
    }

    async fn workspace_create(&self, p: WorkspaceCreateParams) -> ApiResult<WorkspaceResult> {
        let folder = std::path::PathBuf::from(&p.folder);
        if !folder.is_absolute() {
            return Err(ApiError::bad("the folder must be an absolute path"));
        }
        let meta = tokio::fs::metadata(&folder)
            .await
            .map_err(|_| ApiError::not_found(format!("the folder {} does not exist", folder.display())))?;
        if !meta.is_dir() {
            return Err(ApiError::bad(format!("{} is not a folder", folder.display())));
        }
        let folder = crate::os::canonicalize_async(&folder).await?;
        let name = p
            .name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "workspace".into())
            });
        if name.len() > 128 || !smurg_proto::types::is_clean_line(&name, 128) {
            return Err(ApiError::bad(
                "the workspace name is too long or has control characters",
            ));
        }
        if self.state().workspaces.values().any(|w| w.meta.folder == folder) {
            return Err(ApiError::conflict(format!(
                "{} is already a workspace's folder",
                folder.display()
            )));
        }
        self.check_reserved(&folder, None)?;
        let id = WorkspaceId::generate()?;
        let key = generate_signing_key()?;
        let account = self.account();
        let account_relay = (!account.relay.is_empty()).then(|| account.relay.clone());
        let now = util::now_ms();
        let roster = Roster::new_workspace(
            id,
            name.clone(),
            Member {
                user_id: account.user_id.clone(),
                name: account.name.clone(),
                email: account.email.clone(),
                role: MemberRole::Owner,
            },
            Machine {
                machine_id: self.machine_id(),
                user_id: account.user_id.clone(),
                name: self.machine_name().to_string(),
                noise_key: self.keypair().public,
                added_at: now,
            },
            now,
        );
        let signed = SignedRoster::sign(&roster, &key)?;
        let meta = WorkspaceMeta {
            id,
            name,
            folder,
            created_at: now,
            verify_key: hex::encode(key.verifying_key().to_bytes()),
            relay: account_relay,
        };
        let files = WsFiles::new(self.paths(), &id);
        let empty_list: Vec<u8> = b"[]\n".to_vec();
        let writes: Vec<(&str, Vec<u8>)> = vec![
            (
                "workspace.key",
                format!("{}\n", hex::encode(key.to_bytes())).into_bytes(),
            ),
            ("roster.bin", signed.to_bytes()?),
            ("grants.json", b"{}\n".to_vec()),
            ("invites.json", empty_list.clone()),
            ("inbox.json", empty_list.clone()),
            ("sessions.json", empty_list),
            // workspace.json last: a directory without it is skipped at load.
            ("workspace.json", json_bytes(&meta)),
        ];
        crate::util::private_dir(files.dir())?;
        for (n, b) in writes {
            self.persist.write_now(files.file(n), b).await?;
        }
        let ws = Ws {
            verify_key: key.verifying_key(),
            key: Some(key),
            meta,
            roster,
            signed,
            grants: BTreeMap::new(),
            mail: Vec::new(),
            tasks: Vec::new(),
            inbox: Vec::new(),
            sessions: Vec::new(),
            invites: Vec::new(),
            problems: Vec::new(),
            grants_damaged: false,
        };
        let info = ws.info(false, &self.machine_id());
        self.state().workspaces.insert(id, ws);
        self.forget_ended_joins();
        // The account's other computers list this computer's workspaces.
        self.own_changed();
        Ok(WorkspaceResult { workspace: info })
    }
}
