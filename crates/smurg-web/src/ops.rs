//! The local API's ops in a browser (section 11): what a computer of a workspace does is asked of it;
//! what only a daemon has (sessions, folders, mail of its own) is empty or refused.

use crate::member::Space;
use crate::node::{Node, err};
use smurg_proto::check::{checked_prompts, checked_remote, entry_ok, session_ok};
use smurg_proto::ids::{MachineId, SessionId, WorkspaceId};
use smurg_proto::local::{
    AgentsResult, AttachView, ComputersResult, DocOpenResult, DocSyncResult, Empty, ErrorBody,
    FilesListResult, FilesReadResult, FilesWriteResult, InboxListResult, InviteListResult, LOCAL_API,
    MailListResult, Op, OwnPolicy, RequestId, RosterOutcome, SessionAttachResult, SessionCloseResult,
    SessionListResult, SessionResult, StatusResult, TaskListResult, WorkspaceListResult,
    WorkspaceRemoveResult, WorktreeListResult, WorktreeResult,
};
use smurg_proto::peer::{
    AttachData, FEATURE_AGENTS, FEATURE_CLOSE_SESSION, FEATURE_LEAVE, FEATURE_TRANSCRIPT, PeerMsg, PeerReq,
    PeerRes,
};
use smurg_proto::types::{AgentKind, FileRef, Grant, SessionKind};
use smurg_proto::{Base64Bytes, ErrorCode};

/// How long a request waits for a computer's answer, in ms.
const FORWARD_MS: u64 = 60_000;
/// The same for what a closed tab of the page waits for.
const SHORT_MS: u64 = 10_000;
/// Requests in flight to one computer.
const MAX_PENDING: usize = 256;

/// A request that waits for a computer's answer.
pub(crate) struct Pending {
    rid: Option<RequestId>,
    want: Want,
    deadline: u64,
}

/// What the answer should be, and what it is for.
enum Want {
    /// Anything: the answer is an empty object.
    Any,
    /// `Ok`, for an empty object.
    Ok,
    Attached(SessionId),
    Started,
    Sessions,
    Transcript,
    Prompts,
    Closed,
    Worktrees,
    Worktree,
    Files,
    File,
    Written,
    DocOpened(FileRef),
    DocSync,
    /// This browser leaves the workspace.
    Left,
}

/// A terminal the page watches.
pub(crate) enum View {
    /// Until the screen comes: the output that came before it.
    Waiting(Vec<(u64, Vec<u8>)>),
    /// The offset the page has everything before.
    Live(u64),
}

impl View {
    /// The part of an output chunk the page does not have yet.
    pub(crate) fn take(&mut self, offset: u64, data: Vec<u8>) -> Option<(u64, Vec<u8>)> {
        match self {
            View::Waiting(buf) => {
                if buf.len() < 1024 {
                    buf.push((offset, data));
                }
                None
            }
            View::Live(expected) => {
                let end = offset + data.len() as u64;
                if end <= *expected {
                    return None;
                }
                let skip = usize::try_from(expected.saturating_sub(offset)).unwrap_or(usize::MAX);
                let start = offset.max(*expected);
                *expected = end;
                Some((start, data[skip.min(data.len())..].to_vec()))
            }
        }
    }
}

type Refused = ErrorBody;

fn unexpected() -> ErrorBody {
    err(
        ErrorCode::Internal,
        "the other machine answered with something unexpected",
    )
}

fn only_a_computer() -> ErrorBody {
    err(
        ErrorCode::Forbidden,
        "this is a browser: only a computer that runs smurg can do that",
    )
}

impl Node {
    /// The workspace of a request: the one it names, else the only one.
    fn ws(&self, given: Option<WorkspaceId>) -> Result<WorkspaceId, Refused> {
        match given {
            Some(w) if self.spaces.contains_key(&w) => Ok(w),
            Some(w) => Err(err(ErrorCode::NoWorkspace, format!("no workspace {w}"))),
            None => {
                let mut it = self.spaces.keys();
                match (it.next(), it.next()) {
                    (Some(w), None) => Ok(*w),
                    (None, _) => Err(err(ErrorCode::NoWorkspace, "this browser is in no workspace yet")),
                    _ => Err(err(
                        ErrorCode::BadRequest,
                        "this browser is in several workspaces: name one",
                    )),
                }
            }
        }
    }

    /// The computer a request is for; a browser itself has nothing to ask for.
    fn target(
        &self,
        ws: Option<WorkspaceId>,
        machine: Option<MachineId>,
    ) -> Result<(WorkspaceId, MachineId), Refused> {
        let ws = self.ws(ws)?;
        let m = machine.filter(|m| *m != self.cx.me).ok_or_else(only_a_computer)?;
        match self.spaces.get(&ws).and_then(|s| s.roster.machine(&m)) {
            Some(_) => Ok((ws, m)),
            None => Err(err(
                ErrorCode::NotFound,
                format!("no machine {m} in this workspace"),
            )),
        }
    }

    /// Refuses when the computer does not name the feature in its hello.
    fn needs(&mut self, ws: WorkspaceId, m: MachineId, feature: &str, words: &str) -> Result<(), Refused> {
        let s = self.spaces.get_mut(&ws).ok_or_else(only_a_computer)?;
        match s.room.link(&m) {
            None => Err(s.offline_error(&m)),
            Some(l) if l.features.iter().any(|f| f == feature) => Ok(()),
            Some(_) => Err(err(ErrorCode::Unavailable, words)),
        }
    }

    fn call(&mut self, rid: Option<RequestId>, to: (WorkspaceId, MachineId), body: PeerReq, want: Want) {
        let (ws, m) = to;
        let now = self.cx.now;
        let wait = match &body {
            PeerReq::Detach { .. } | PeerReq::DocClose { .. } | PeerReq::Leave => SHORT_MS,
            _ => FORWARD_MS,
        };
        let refused = match self.spaces.get_mut(&ws) {
            None => Some((want, only_a_computer())),
            Some(s) => match s.room.link(&m) {
                None => Some((want, s.offline_error(&m))),
                Some(l) if l.pending.len() >= MAX_PENDING => Some((
                    want,
                    err(ErrorCode::Unavailable, "too many requests wait for that machine"),
                )),
                Some(l) => {
                    let id = l.next_id;
                    l.next_id += 1;
                    l.pending.insert(
                        id,
                        Pending {
                            rid,
                            want,
                            deadline: now + wait,
                        },
                    );
                    let sent = s.say(&mut self.cx, &m, &PeerMsg::Req { id, body });
                    if !sent && let Some(p) = s.room.link(&m).and_then(|l| l.pending.remove(&id)) {
                        let e = err(ErrorCode::TooLarge, "the request is too large");
                        self.answer(ws, m, p, Err(e));
                    }
                    return;
                }
            },
        };
        if let Some((want, e)) = refused {
            let p = Pending {
                rid,
                want,
                deadline: 0,
            };
            self.answer(ws, m, p, Err(e));
        }
    }

    /// The channel of a request that waits is gone.
    pub(crate) fn answer_lost(&mut self, ws: WorkspaceId, m: MachineId, p: Pending, e: ErrorBody) {
        self.answer(ws, m, p, Err(e));
    }

    /// Answers the requests that waited too long.
    pub(crate) fn late_requests(&mut self, ws: WorkspaceId) {
        let now = self.cx.now;
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let mut late = Vec::new();
        for (m, p) in &mut s.room.peers {
            let Some(l) = &mut p.link else { continue };
            let ids: Vec<u64> = l
                .pending
                .iter()
                .filter(|(_, p)| now >= p.deadline)
                .map(|(id, _)| *id)
                .collect();
            late.extend(
                ids.into_iter()
                    .filter_map(|id| Some((*m, l.pending.remove(&id)?))),
            );
        }
        for (m, p) in late {
            let e = err(ErrorCode::Timeout, "the other machine did not answer in time");
            self.answer(ws, m, p, Err(e));
        }
    }

    /// Turns a computer's answer into the page's.
    pub(crate) fn answer(
        &mut self,
        ws: WorkspaceId,
        m: MachineId,
        p: Pending,
        r: Result<PeerRes, ErrorBody>,
    ) {
        let Pending { rid, want, .. } = p;
        if let Want::Left = want {
            return self.left(ws, rid, r.is_ok());
        }
        if let Want::Attached(session) = want {
            return self.attached(ws, m, rid, session, r);
        }
        if let Want::DocOpened(file) = &want
            && !matches!(r, Ok(PeerRes::DocOpened { .. }))
            && let Some(s) = self.spaces.get_mut(&ws)
        {
            s.docs.remove(&(m, file.path.clone(), file.worktree.clone()));
        }
        let Some(rid) = rid else { return };
        let cx = &mut self.cx;
        let r = match r {
            Ok(r) => r,
            Err(e) => return cx.respond::<()>(rid, Err(e)),
        };
        match (want, r) {
            (Want::Any, _) | (Want::Ok, PeerRes::Ok) => cx.respond(rid, Ok(Empty {})),
            (Want::Started, PeerRes::Session(session)) if session_ok(&m, &session) => {
                cx.respond(rid, Ok(SessionResult { session }))
            }
            (Want::Sessions, PeerRes::Sessions(list)) => {
                let sessions: Vec<_> = list.into_iter().filter(|s| session_ok(&m, s)).collect();
                if let Some(l) = self.spaces.get_mut(&ws).and_then(|s| s.room.link(&m)) {
                    l.sessions = sessions.clone();
                }
                cx.respond(rid, Ok(SessionListResult { machine: m, sessions }))
            }
            (Want::Transcript, PeerRes::Transcript(r)) => cx.respond(rid, Ok(checked_remote(r))),
            (Want::Prompts, PeerRes::Prompts(r)) => cx.respond(rid, Ok(checked_prompts(r))),
            (Want::Closed, PeerRes::Closed(o)) => {
                cx.respond(rid, Ok(SessionCloseResult { outcome: Some(o) }))
            }
            (Want::Worktrees, PeerRes::Worktrees(worktrees)) => {
                cx.respond(rid, Ok(WorktreeListResult { worktrees }))
            }
            (Want::Worktree, PeerRes::Worktree(worktree)) => cx.respond(rid, Ok(WorktreeResult { worktree })),
            (Want::Files, PeerRes::Files(entries)) => cx.respond(
                rid,
                Ok(FilesListResult {
                    entries: entries.into_iter().filter(entry_ok).collect(),
                }),
            ),
            (
                Want::File,
                PeerRes::FileData {
                    data,
                    modified,
                    binary,
                },
            ) => cx.respond(
                rid,
                Ok(FilesReadResult {
                    data: Base64Bytes::new(data),
                    modified,
                    binary,
                }),
            ),
            (Want::Written, PeerRes::FileWritten { modified }) => {
                cx.respond(rid, Ok(FilesWriteResult { modified }))
            }
            (Want::DocOpened(_), PeerRes::DocOpened { state, writable }) => cx.respond(
                rid,
                Ok(DocOpenResult {
                    state: Base64Bytes::new(state),
                    writable,
                }),
            ),
            (Want::DocSync, PeerRes::DocSync { message }) => cx.respond(
                rid,
                Ok(DocSyncResult {
                    message: message.map(Base64Bytes::new),
                }),
            ),
            _ => cx.respond::<()>(rid, Err(unexpected())),
        }
    }

    /// The screen of a terminal came: the page gets it, then the output that came meanwhile.
    fn attached(
        &mut self,
        ws: WorkspaceId,
        m: MachineId,
        rid: Option<RequestId>,
        session: SessionId,
        r: Result<PeerRes, ErrorBody>,
    ) {
        let Some(rid) = rid else { return };
        let Some(s) = self.spaces.get_mut(&ws) else { return };
        let info = s
            .room
            .link(&m)
            .and_then(|l| l.sessions.iter().find(|i| i.id == session).cloned());
        let (data, info) = match (r, info) {
            (Ok(PeerRes::Attached(d)), Some(i)) => (d, i),
            (r, info) => {
                s.views.remove(&(m, session));
                let e = match (r, info) {
                    (Err(e), _) => e,
                    (Ok(PeerRes::Attached(_)), None) => {
                        self.call(None, (ws, m), PeerReq::Detach { session }, Want::Any);
                        err(ErrorCode::NotFound, "no such session on that machine")
                    }
                    _ => unexpected(),
                };
                return self.cx.respond::<()>(rid, Err(e));
            }
        };
        let (data, next) = match data {
            AttachData::Snapshot {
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
            AttachData::Tail { from_offset, data } => {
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
        let early = match s.views.insert((m, session), View::Live(next)) {
            Some(View::Waiting(b)) => b,
            // The page stopped watching while it waited.
            None => {
                s.views.remove(&(m, session));
                Vec::new()
            }
            Some(View::Live(_)) => Vec::new(),
        };
        self.cx
            .respond(rid, Ok(SessionAttachResult { session: info, data }));
        for (offset, data) in early {
            let part = self
                .spaces
                .get_mut(&ws)
                .and_then(|s| s.views.get_mut(&(m, session)))
                .and_then(|v| v.take(offset, data));
            if let Some((offset, data)) = part {
                self.output(ws, m, session, offset, data);
            }
        }
    }

    /// Forgets a workspace here.
    fn left(&mut self, ws: WorkspaceId, rid: Option<RequestId>, told: bool) {
        let Some(mut s) = self.spaces.remove(&ws) else {
            return;
        };
        let was_out = s.gone.is_some();
        s.room.stop(&mut self.cx);
        self.dirty = true;
        let Some(rid) = rid else { return };
        let roster = match (was_out, told) {
            (true, _) => RosterOutcome::WasOut,
            (false, true) => RosterOutcome::Left,
            (false, false) => RosterOutcome::OwnerNotTold,
        };
        let r = self.removed(ws, s.roster.name.clone(), roster);
        self.cx.respond(rid, Ok(r));
    }

    fn removed(&self, workspace: WorkspaceId, name: String, roster: RosterOutcome) -> WorkspaceRemoveResult {
        WorkspaceRemoveResult {
            workspace,
            name,
            folder: String::new(),
            machine: self.cx.me,
            roster,
            told: 0,
            not_told: 0,
            ended_sessions: Vec::new(),
            left_sessions: Vec::new(),
        }
    }

    fn leave(&mut self, rid: RequestId, ws: WorkspaceId) {
        let asked = self.joins.get(&ws).map(|j| j.view.name.clone());
        if let Some(name) = asked {
            self.join_cancel(ws);
            if !self.spaces.contains_key(&ws) {
                // Nothing but the asking to take back.
                let r = self.removed(ws, name, RosterOutcome::WasOut);
                return self.cx.respond(rid, Ok(r));
            }
        }
        let Some(s) = self.spaces.get_mut(&ws) else {
            let e = err(ErrorCode::NoWorkspace, format!("no workspace {ws}"));
            return self.cx.respond::<()>(rid, Err(e));
        };
        let owner = s.roster.owner().map(|o| o.user_id.clone());
        let to = s
            .room
            .peers
            .iter()
            .find(|(m, p)| {
                p.link
                    .as_ref()
                    .is_some_and(|l| l.features.iter().any(|f| f == FEATURE_LEAVE))
                    && s.roster.machine(m).map(|x| &x.user_id) == owner.as_ref()
            })
            .map(|(m, _)| *m);
        match to {
            Some(m) if s.gone.is_none() => self.call(Some(rid), (ws, m), PeerReq::Leave, Want::Left),
            _ => self.left(ws, Some(rid), false),
        }
    }

    pub(crate) fn status(&self) -> StatusResult {
        StatusResult {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: smurg_proto::PROTOCOL,
            machine_id: self.cx.me,
            machine_name: self.machine_name(),
            account: Some(self.cx.account.clone()),
            workspaces: self.spaces.values().map(Space::info).collect(),
            pid: 0,
            api: LOCAL_API,
            default_grant: Grant::MEMBER_DEFAULT,
            auto_register: false,
            approve_messages: false,
            share_conversations: false,
            agents: Vec::new(),
            default_agent: None,
            login: None,
            login_error: None,
            joins: self.joins.values().map(|j| j.view.clone()).collect(),
            problems: Vec::new(),
            log: None,
            own_computers: OwnPolicy::Off,
            computers: self.own.view(),
            computers_online: self.own.room.online,
            computers_error: self.own.room.error.clone().filter(|_| !self.own.room.online),
        }
    }

    /// One request of the page that is not for another computer of the account.
    pub(crate) fn op(&mut self, rid: RequestId, op: Op) {
        if let Err(e) = self.try_op(rid.clone(), op) {
            self.cx.respond::<()>(rid, Err(e));
        }
    }

    fn try_op(&mut self, rid: RequestId, op: Op) -> Result<(), Refused> {
        let r = Some(rid.clone());
        match op {
            Op::Status(_) => {
                let s = self.status();
                self.cx.respond(rid, Ok(s));
            }
            Op::WorkspaceList(_) => {
                let workspaces = self.spaces.values().map(Space::info).collect();
                self.cx.respond(rid, Ok(WorkspaceListResult { workspaces }));
            }
            Op::WorkspaceRemove(p) => self.leave(rid, p.workspace),
            Op::Members(p) => {
                let ws = self.ws(p.workspace)?;
                let m = self.spaces.get(&ws).map(|s| s.members(&self.cx));
                self.cx.respond(rid, m.ok_or_else(only_a_computer));
            }
            Op::Join(p) => self.join(rid, p.link, false),
            Op::JoinStart(p) => self.join(rid, p.link, true),
            Op::InboxList(_) => self.cx.respond(rid, Ok(InboxListResult { items: Vec::new() })),
            Op::MailList(_) => self.cx.respond(rid, Ok(MailListResult { messages: Vec::new() })),
            Op::TaskList(_) => self.cx.respond(rid, Ok(TaskListResult { tasks: Vec::new() })),
            Op::InviteList(_) => self.cx.respond(rid, Ok(InviteListResult { invites: Vec::new() })),
            Op::Agents(_) => self.cx.respond(rid, Ok(AgentsResult { agents: Vec::new() })),
            Op::ComputerForget(p) => {
                self.own_forget(&p.machine)?;
                let computers = self.own.view();
                self.cx.respond(rid, Ok(ComputersResult { computers }));
            }
            Op::ComputerLeave(p) => {
                self.own_leave(&p.machine);
                self.cx.respond(rid, Ok(Empty {}));
            }
            Op::SessionList(p) => {
                if p.machine.is_none_or(|m| m == self.cx.me) {
                    self.ws(p.workspace)?;
                    let machine = self.cx.me;
                    let sessions = Vec::new();
                    self.cx.respond(rid, Ok(SessionListResult { machine, sessions }));
                    return Ok(());
                }
                let to = self.target(p.workspace, p.machine)?;
                self.call(r, to, PeerReq::ListSessions, Want::Sessions);
            }
            Op::SessionStart(p) => {
                let to = self.target(p.workspace, p.machine)?;
                if p.prompt.is_some() {
                    return Err(err(
                        ErrorCode::BadRequest,
                        "a first prompt is for sessions on this machine only",
                    ));
                }
                let knows = self.needs(to.0, to.1, FEATURE_AGENTS, "").is_ok();
                if p.kind == SessionKind::Claude && !knows && p.agent.is_some_and(|a| a != AgentKind::Claude)
                {
                    return Err(err(
                        ErrorCode::BadRequest,
                        "that machine runs an older smurg that starts only Claude Code: update smurg there",
                    ));
                }
                let req = PeerReq::StartSession {
                    kind: p.kind,
                    agent: p.agent.filter(|_| knows),
                    cwd_worktree: p.worktree,
                    title: p.title,
                    name: p.name,
                };
                self.call(r, to, req, Want::Started);
            }
            Op::SessionAttach(p) => {
                let to = self.target(p.workspace, p.machine)?;
                if let Some(s) = self.spaces.get_mut(&to.0)
                    && s.room.link(&to.1).is_some()
                {
                    s.views.insert((to.1, p.session), View::Waiting(Vec::new()));
                }
                let req = PeerReq::Attach {
                    session: p.session,
                    have_offset: p.have_offset,
                };
                self.call(r, to, req, Want::Attached(p.session));
            }
            Op::SessionDetach(p) => {
                let seen: Vec<_> = self
                    .spaces
                    .values()
                    .flat_map(|s| s.views.keys().map(|(m, x)| (s.id, *m, *x)))
                    .filter(|(.., x)| *x == p.session)
                    .collect();
                for (ws, m, session) in seen {
                    if let Some(s) = self.spaces.get_mut(&ws) {
                        s.views.remove(&(m, session));
                    }
                    self.call(None, (ws, m), PeerReq::Detach { session }, Want::Any);
                }
                self.cx.respond(rid, Ok(Empty {}));
            }
            Op::SessionInput(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::Input {
                    session: p.session,
                    data: p.data.into_inner(),
                };
                self.call(r, to, req, Want::Any);
            }
            Op::SessionClose(p) => {
                let to = self.target(p.workspace, p.machine)?;
                self.needs(
                    to.0,
                    to.1,
                    FEATURE_CLOSE_SESSION,
                    "that machine runs an older smurg that cannot end or remove its sessions for another machine: \
                     update smurg there (smurg 0.9.5 or later)",
                )?;
                self.call(r, to, PeerReq::CloseSession { session: p.session }, Want::Closed);
            }
            Op::SessionTranscript(p) => {
                let to = self.conversation(p.workspace, p.machine)?;
                let req = PeerReq::Transcript {
                    session: p.session,
                    after: p.after,
                };
                self.call(r, to, req, Want::Transcript);
            }
            Op::SessionPrompt(p) => {
                let to = self.conversation(p.workspace, p.machine)?;
                let req = PeerReq::Prompt {
                    session: p.session,
                    text: p.text,
                };
                self.call(r, to, req, Want::Prompts);
            }
            Op::SessionPromptDrop(p) => {
                let to = self.conversation(p.workspace, p.machine)?;
                let req = PeerReq::PromptDrop {
                    session: p.session,
                    id: p.id,
                };
                self.call(r, to, req, Want::Prompts);
            }
            Op::WorktreeList(p) => {
                let to = self.target(p.workspace, p.machine)?;
                self.call(r, to, PeerReq::WorktreeList, Want::Worktrees);
            }
            Op::WorktreeCreate(p) => {
                let to = self.target(p.workspace, p.machine)?;
                self.call(r, to, PeerReq::WorktreeCreate { name: p.name }, Want::Worktree);
            }
            Op::WorktreeRemove(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::WorktreeRemove {
                    name: p.name,
                    force: p.force,
                };
                self.call(r, to, req, Want::Any);
            }
            Op::FilesList(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::FilesList {
                    dir: p.dir,
                    recursive: p.recursive,
                };
                self.call(r, to, req, Want::Files);
            }
            Op::FilesRead(p) => {
                let to = self.target(p.workspace, p.machine)?;
                self.call(r, to, PeerReq::FilesRead { file: p.file }, Want::File);
            }
            Op::FilesWrite(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::FilesWrite {
                    file: p.file,
                    data: p.data.into_inner(),
                    if_modified: p.if_modified,
                };
                self.call(r, to, req, Want::Written);
            }
            Op::FilesCreate(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::FilesCreate {
                    file: p.file,
                    dir: p.dir,
                };
                self.call(r, to, req, Want::Ok);
            }
            Op::FilesRename(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::FilesRename {
                    from: p.from,
                    to: p.to,
                };
                self.call(r, to, req, Want::Ok);
            }
            Op::FilesDelete(p) => {
                let to = self.target(p.workspace, p.machine)?;
                self.call(r, to, PeerReq::FilesDelete { file: p.file }, Want::Ok);
            }
            Op::DocOpen(p) => {
                let to = self.target(p.workspace, p.machine)?;
                if let Some(s) = self.spaces.get_mut(&to.0) {
                    s.docs
                        .insert((to.1, p.file.path.clone(), p.file.worktree.clone()));
                }
                let req = PeerReq::DocOpen { file: p.file.clone() };
                self.call(r, to, req, Want::DocOpened(p.file));
            }
            Op::DocSync(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::DocSync {
                    file: p.file,
                    message: p.message.into_inner(),
                };
                self.call(r, to, req, Want::DocSync);
            }
            Op::DocUpdate(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::DocUpdate {
                    file: p.file,
                    update: p.update.into_inner(),
                };
                self.call(r, to, req, Want::Ok);
            }
            Op::DocAwareness(p) => {
                let to = self.target(p.workspace, p.machine)?;
                let req = PeerReq::DocAwareness {
                    file: p.file,
                    update: p.update.into_inner(),
                };
                self.call(r, to, req, Want::Ok);
            }
            Op::DocClose(p) => {
                let to = self.target(p.workspace, p.machine)?;
                if let Some(s) = self.spaces.get_mut(&to.0) {
                    s.docs
                        .remove(&(to.1, p.file.path.clone(), p.file.worktree.clone()));
                }
                // The answer waits for the other machine to know, as in the daemon: an open that follows
                // this close must not be counted there while this document still is.
                self.call(r, to, PeerReq::DocClose { file: p.file }, Want::Any);
            }
            _ => return Err(only_a_computer()),
        }
        Ok(())
    }

    /// The computer whose conversation a request is about; it must show them to members.
    fn conversation(
        &mut self,
        ws: Option<WorkspaceId>,
        m: Option<MachineId>,
    ) -> Result<(WorkspaceId, MachineId), Refused> {
        let to = self.target(ws, m)?;
        self.needs(
            to.0,
            to.1,
            FEATURE_TRANSCRIPT,
            "that machine runs an older smurg that does not show its agents' conversations to other members: \
             update smurg there (smurg 0.9.3 or later)",
        )?;
        Ok(to)
    }
}
