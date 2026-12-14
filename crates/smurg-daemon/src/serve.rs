//! Serving another machine's requests (sections 3 and 6). Every request is checked first against the
//! grant the machine's owner gave the caller's member here ([`PeerReq::capability`]); mail and tasks
//! are checked for who they claim to be from; a `TaskUpdate` is taken only from the machine the task
//! was offered to. A refusal is `PeerError { code: Forbidden }`.
//!
//! Also here: the terminal output forwarded to a remote viewer (bounded: a slow viewer gets a gap in
//! the offsets and attaches again, the PTY never waits) and the remote terminals this machine's app
//! watches.

use crate::peers::PeerHandle;
use crate::pty::{AttachData as LocalAttach, Chunk};
use crate::sessions::StartReq;
use crate::state::{MailKey, MailRec, Ws};
use crate::{Daemon, lock, util, worktree};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, MailId, SessionId, TaskId, UserId, WorkspaceId};
use smurg_proto::peer::{AttachData, PeerError, PeerEvent, PeerMsg, PeerReq, PeerRes};
use smurg_proto::roster::Machine;
use smurg_proto::types::{
    Address, Capability, Grant, MAX_LINE_CHARS, MAX_MAIL_BODY, MAX_TASK_SPEC, Mail, MailKind, Role, Task,
    TaskSpec, TaskState, TaskUpdate, is_clean_line, is_clean_text, validate_name,
};
use std::sync::Arc;
use tokio::sync::broadcast;

/// The most bytes one `Input` carries.
const MAX_INPUT: usize = 64 * 1024;
/// The most local terminals one peer watches at once.
const MAX_WATCHING: usize = 32;
/// The largest `Output` chunk taken from or sent to a peer.
pub(crate) const MAX_OUTPUT_CHUNK: usize = 64 * 1024;

/// What a checked mail from a peer is.
enum PeerMail {
    /// Ordinary mail; `true` when this machine asked for it (delivered without the grant's hold).
    Deliver(bool),
    /// A notice about mail this machine sent there (not allowed, agent exited).
    Notice,
}

fn forbidden(m: impl Into<String>) -> PeerError {
    PeerError::forbidden(m)
}

fn role_word(r: Role) -> &'static str {
    match r {
        Role::Viewer => "viewer",
        Role::Editor => "editor",
        Role::Agent => "agent",
    }
}

fn cap_word(c: Capability) -> &'static str {
    match c {
        Capability::ListSessions => "listing sessions",
        Capability::Watch => "watching a terminal",
        Capability::ReadFiles => "reading files",
        Capability::ListWorktrees => "listing worktrees",
        Capability::EditFiles => "editing files",
        Capability::Type => "typing into a terminal",
        Capability::StartSession => "starting a session",
        Capability::StartTask => "starting a task",
        Capability::CreateWorktree => "creating a worktree",
        Capability::RemoveWorktree => "removing a worktree",
        Capability::DeliverMail => "mail without asking",
    }
}

/// The caller of a peer request, looked up in this machine's roster at the time of the request.
struct PeerCaller {
    machine: Machine,
    user: UserId,
    member_name: String,
    grant: Grant,
    /// Another machine of this machine's own account.
    own: bool,
}

enum After {
    Watch(SessionId, broadcast::Receiver<Arc<Chunk>>),
    /// The caller's machine leaves the workspace: taken out of the roster once the answer is on its way
    /// (the new roster closes the channel the answer goes on).
    Leave(MachineId),
    /// Document messages for other clients (after the answer).
    Deliver(Vec<smurg_files::Delivery<crate::files::Client>>),
}

impl Daemon {
    /// The account and grant of a peer machine now; refused when the roster does not list it.
    fn peer_caller(&self, ws: &WorkspaceId, m: &MachineId) -> Result<PeerCaller, PeerError> {
        let st = self.state();
        let w = st
            .workspaces
            .get(ws)
            .ok_or_else(|| PeerError::new(ErrorCode::NotFound, "no such workspace"))?;
        let machine = w
            .roster
            .machine(m)
            .cloned()
            .ok_or_else(|| forbidden("your machine is not in this workspace's roster"))?;
        let user = machine.user_id.clone();
        let own = Some(&user) == w.my_user(&self.machine_id()).as_ref();
        let grant = if own {
            Grant::OWN_MACHINE
        } else if w.roster.member(&user).is_some() {
            self.grant_of(w, &user)
        } else {
            return Err(forbidden("your account is not a member of this workspace"));
        };
        Ok(PeerCaller {
            member_name: w.member_name(&user),
            machine,
            user,
            grant,
            own,
        })
    }

    /// Serves one request in its own task (at most `MAX_SERVING` at once per peer).
    pub(crate) fn spawn_serve(self: Arc<Self>, h: Arc<PeerHandle>, id: u64, body: PeerReq) {
        let Ok(permit) = h.busy.clone().try_acquire_owned() else {
            let _ = h.out.try_send(PeerMsg::Res {
                id,
                result: Err(PeerError::new(
                    ErrorCode::Unavailable,
                    "too many requests at once",
                )),
            });
            return;
        };
        tokio::spawn(async move {
            let (result, after) = self.serve_peer(&h, body).await;
            let _ = h.out.send(PeerMsg::Res { id, result }).await;
            match after {
                Some(After::Watch(session, rx)) => self.forward_output(&h, session, rx),
                Some(After::Deliver(dels)) => self.deliver(h.ws, dels),
                Some(After::Leave(m)) => {
                    self.answer_out(&h).await;
                    self.machine_leaves(&h.ws, &m);
                }
                None => {}
            }
            drop(permit);
        });
    }

    async fn serve_peer(
        self: &Arc<Self>,
        h: &Arc<PeerHandle>,
        body: PeerReq,
    ) -> (Result<PeerRes, PeerError>, Option<After>) {
        let ws = h.ws;
        let caller = match self.checked_caller(&ws, &h.machine, &body) {
            Ok(c) => c,
            Err(e) => return (Err(e), None),
        };
        match body {
            PeerReq::Attach { session, have_offset } => match self.serve_attach(h, &ws, session, have_offset)
            {
                Ok((res, rx)) => (Ok(res), Some(After::Watch(session, rx))),
                Err(e) => (Err(e), None),
            },
            b @ (PeerReq::FilesList { .. }
            | PeerReq::FilesRead { .. }
            | PeerReq::FilesWrite { .. }
            | PeerReq::FilesCreate { .. }
            | PeerReq::FilesRename { .. }
            | PeerReq::FilesDelete { .. }
            | PeerReq::DocOpen { .. }) => {
                let (r, dels) = self.serve_files(&ws, h.machine, caller.grant.role, b).await;
                (r, Some(After::Deliver(dels)))
            }
            PeerReq::Leave => match self.can_take_leave(&ws, &h.machine) {
                Ok(()) => (Ok(PeerRes::Ok), Some(After::Leave(h.machine))),
                Err(e) => (Err(PeerError::new(e.code, e.message)), None),
            },
            other => (self.serve_simple(&ws, h, &caller, other).await, None),
        }
    }

    /// 1. Who is asking, and with which grant: from the roster and the grants as they are now.
    /// 2. The grant check, before anything else.
    fn checked_caller(
        &self,
        ws: &WorkspaceId,
        m: &MachineId,
        body: &PeerReq,
    ) -> Result<PeerCaller, PeerError> {
        let caller = self.peer_caller(ws, m)?;
        let conversation = matches!(
            body,
            PeerReq::Transcript { .. } | PeerReq::Prompt { .. } | PeerReq::PromptDrop { .. }
        );
        // The owner's switch closes the conversations to every other member, whatever their grant; the
        // owner's own other machines are not affected (section 7a).
        if conversation && !caller.own && !self.settings().share_conversations {
            return Err(forbidden(format!(
                "the owner of {} does not share the conversations of its agents with other members \
                 (the setting share_conversations is off there; smurg settings --share-conversations on \
                 opens it)",
                self.name_in_ws(ws)
            )));
        }
        if let PeerReq::Prompt { .. } = body
            && !caller.grant.allows(Capability::Type)
        {
            let name = self.name_in_ws(ws);
            // The name is the caller's own choice: only a harmless one goes into the command.
            let member = smurg_proto::local::grant_command_name(&caller.member_name);
            return Err(forbidden(format!(
                "writing a prompt to an agent on {name} needs the agent role there; you have {}. The owner \
                 of {name} can allow it with: smurg grant {member} --role agent",
                role_word(caller.grant.role)
            )));
        }
        if let PeerReq::CloseSession { .. } = body
            && !caller.grant.allows(Capability::Type)
        {
            let name = self.name_in_ws(ws);
            let member = smurg_proto::local::grant_command_name(&caller.member_name);
            return Err(forbidden(format!(
                "ending or removing a session on {name} needs the agent role there; you have {}. The owner \
                 of {name} can allow it with: smurg grant {member} --role agent",
                role_word(caller.grant.role)
            )));
        }
        if let Some(cap) = body.capability()
            && !caller.grant.allows(cap)
        {
            return Err(forbidden(format!(
                "{} needs the {} role on {}; you have {}",
                cap_word(cap),
                role_word(cap.min_role()),
                self.name_in_ws(ws),
                role_word(caller.grant.role)
            )));
        }
        Ok(caller)
    }

    /// The grant check of a request (as [`Daemon::serve_peer`] does it); the caller's role now.
    pub(crate) fn peer_grant_check(
        &self,
        ws: &WorkspaceId,
        m: &MachineId,
        body: &PeerReq,
    ) -> Result<Role, PeerError> {
        self.checked_caller(ws, m, body).map(|c| c.grant.role)
    }

    async fn serve_simple(
        self: &Arc<Self>,
        ws: &WorkspaceId,
        h: &Arc<PeerHandle>,
        caller: &PeerCaller,
        body: PeerReq,
    ) -> Result<PeerRes, PeerError> {
        let api = |e: crate::ApiError| PeerError::new(e.code, e.message);
        match body {
            PeerReq::ListSessions => Ok(PeerRes::Sessions(self.local_sessions(ws))),
            PeerReq::Attach { .. } => Err(PeerError::new(ErrorCode::Internal, "attach")),
            PeerReq::Detach { session } => {
                if let Some(t) = lock(&h.watching).remove(&session) {
                    t.abort();
                }
                Ok(PeerRes::Ok)
            }
            PeerReq::Input { session, data } => {
                if data.len() > MAX_INPUT {
                    return Err(PeerError::new(ErrorCode::TooLarge, "input over 64 KiB"));
                }
                self.local_session_in(ws, &session)?;
                self.input_local(&session, data).map_err(api)?;
                Ok(PeerRes::Ok)
            }
            PeerReq::StartSession {
                kind,
                agent,
                cwd_worktree,
                title,
                name,
            } => {
                if title.as_ref().is_some_and(|t| !is_clean_line(t, MAX_LINE_CHARS)) {
                    return Err(PeerError::new(
                        ErrorCode::BadRequest,
                        "the title must be one line of at most 200 characters without control characters",
                    ));
                }
                // A session the owner started from another own machine is the owner's; one another member
                // started works for that member.
                let mine = self
                    .state()
                    .workspaces
                    .get(ws)
                    .and_then(|w| w.my_user(&self.machine_id()))
                    .is_some_and(|me| me == caller.user);
                let s = self
                    .start_session(StartReq {
                        ws: *ws,
                        kind,
                        agent,
                        name,
                        worktree: cwd_worktree,
                        title,
                        prompt: None,
                        cols: None,
                        rows: None,
                        task: None,
                        standing: if mine {
                            smurg_proto::local::Standing::Owner
                        } else {
                            smurg_proto::local::Standing::Member
                        },
                    })
                    .await
                    .map_err(api)?;
                Ok(PeerRes::Session(s.info()))
            }
            PeerReq::Mail(mail) => {
                if !lock(&h.mail_rate).take() {
                    return Err(PeerError::new(
                        ErrorCode::Unavailable,
                        "too many mails and tasks at once: slow down",
                    ));
                }
                match self.check_peer_mail(ws, caller, &mail)? {
                    PeerMail::Notice => {
                        self.notice_from_peer(ws, caller.machine.machine_id, &mail)
                            .map_err(api)?;
                        Ok(PeerRes::MailAccepted { held: false })
                    }
                    PeerMail::Deliver(solicited) => {
                        let held = self
                            .incoming_mail_from(ws, mail, solicited, Some(caller.machine.machine_id))
                            .map_err(api)?;
                        Ok(PeerRes::MailAccepted { held })
                    }
                }
            }
            PeerReq::TaskOffer(spec) => {
                if !lock(&h.mail_rate).take() {
                    return Err(PeerError::new(
                        ErrorCode::Unavailable,
                        "too many mails and tasks at once: slow down",
                    ));
                }
                self.check_peer_task(ws, caller, &spec)?;
                let t = self
                    .offer_task_from(*ws, spec, Some(caller.machine.machine_id))
                    .await
                    .map_err(api)?;
                Ok(PeerRes::Task(self.task_update(ws, &t)))
            }
            PeerReq::TaskUpdate(up) => {
                if let Some(task) = self.apply_task_update(ws, &caller.machine, up)? {
                    let delay = self.cfg.timings.final_note_delay;
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    self.task_final_note(*ws, &task);
                }
                Ok(PeerRes::Ok)
            }
            PeerReq::Transcript { session, after } => {
                self.local_session_in(ws, &session)?;
                let r = self
                    .session_transcript(smurg_proto::local::SessionTranscriptParams {
                        workspace: None,
                        machine: None,
                        session,
                        after,
                    })
                    .await
                    .map_err(api)?;
                Ok(PeerRes::Transcript(r))
            }
            PeerReq::Prompt { session, text } => {
                self.local_session_in(ws, &session)?;
                // The owner's own other machines write as the owner; another member is named.
                let from = (!caller.own).then(|| smurg_proto::local::PromptAuthor {
                    user_id: caller.user.clone(),
                    name: caller.member_name.clone(),
                });
                let r = self.session_prompt(&session, &text, from).map_err(api)?;
                Ok(PeerRes::Prompts(r))
            }
            PeerReq::PromptDrop { session, id } => {
                self.local_session_in(ws, &session)?;
                let by = (!caller.own).then_some(&caller.user);
                let r = self.session_prompt_drop(&session, id, by).map_err(api)?;
                Ok(PeerRes::Prompts(r))
            }
            PeerReq::CloseSession { session } => {
                // Only a session of the workspace this channel belongs to.
                let outcome = self.close_local(Some(*ws), &session).map_err(api)?;
                Ok(PeerRes::Closed(outcome))
            }
            PeerReq::Leave => Err(PeerError::new(ErrorCode::Internal, "misrouted request")),
            PeerReq::WorktreeList => {
                let folder = self.folder_of(ws).map_err(api)?;
                Ok(PeerRes::Worktrees(worktree::list(&folder).await.map_err(api)?))
            }
            PeerReq::WorktreeCreate { name } => {
                let folder = self.folder_of(ws).map_err(api)?;
                let w = worktree::create(&folder, &name).await.map_err(api)?;
                self.files_roots_changed(ws).await;
                Ok(PeerRes::Worktree(w))
            }
            PeerReq::WorktreeRemove { name, force } => {
                let folder = self.folder_of(ws).map_err(api)?;
                self.worktree_in_use(ws, &name, force).await.map_err(api)?;
                worktree::remove(&folder, &name, force).await.map_err(api)?;
                self.files_roots_changed(ws).await;
                Ok(PeerRes::Ok)
            }
            // Served in `serve_peer` (files, open) and by the channel actor (the other doc messages).
            PeerReq::FilesList { .. }
            | PeerReq::FilesRead { .. }
            | PeerReq::FilesWrite { .. }
            | PeerReq::FilesCreate { .. }
            | PeerReq::FilesRename { .. }
            | PeerReq::FilesDelete { .. }
            | PeerReq::DocOpen { .. }
            | PeerReq::DocSync { .. }
            | PeerReq::DocUpdate { .. }
            | PeerReq::DocClose { .. }
            | PeerReq::DocAwareness { .. } => Err(PeerError::new(ErrorCode::Internal, "misrouted request")),
        }
    }

    fn local_session_in(&self, ws: &WorkspaceId, s: &SessionId) -> Result<Arc<crate::Session>, PeerError> {
        self.session(s)
            .filter(|x| &x.workspace == ws)
            .ok_or_else(|| PeerError::new(ErrorCode::NotFound, "no such session on this machine"))
    }

    pub(crate) fn folder_of(&self, ws: &WorkspaceId) -> crate::ApiResult<std::path::PathBuf> {
        self.state()
            .workspaces
            .get(ws)
            .map(|w| w.meta.folder.clone())
            .ok_or_else(|| crate::ApiError::not_found("no such workspace"))
    }

    fn serve_attach(
        &self,
        h: &Arc<PeerHandle>,
        ws: &WorkspaceId,
        session: SessionId,
        have_offset: Option<u64>,
    ) -> Result<(PeerRes, broadcast::Receiver<Arc<Chunk>>), PeerError> {
        self.local_session_in(ws, &session)?;
        {
            let w = lock(&h.watching);
            if w.len() >= MAX_WATCHING && !w.contains_key(&session) {
                return Err(PeerError::new(
                    ErrorCode::TooLarge,
                    "too many terminals watched at once",
                ));
            }
        }
        let (_, data, rx) = self
            .attach_local(&session, have_offset)
            .map_err(|e| PeerError::new(e.code, e.message))?;
        let data = match data {
            LocalAttach::Snapshot {
                screen,
                next_offset,
                cols,
                rows,
            } => AttachData::Snapshot {
                screen,
                next_offset,
                cols,
                rows,
            },
            LocalAttach::Tail { from_offset, data } => AttachData::Tail { from_offset, data },
        };
        Ok((PeerRes::Attached(data), rx))
    }

    /// Forwards a local terminal's output to a remote viewer. The queue to the peer is bounded and
    /// never awaited: a chunk that does not fit is skipped, the viewer sees the gap in the offsets and
    /// attaches again.
    fn forward_output(
        &self,
        h: &Arc<PeerHandle>,
        session: SessionId,
        mut rx: broadcast::Receiver<Arc<Chunk>>,
    ) {
        let out = h.out.clone();
        let task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(c) => {
                        let ev = PeerMsg::Ev(PeerEvent::Output {
                            session,
                            offset: c.offset,
                            data: c.data.clone(),
                        });
                        match out.try_send(ev) {
                            Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(old) = lock(&h.watching).insert(session, task) {
            old.abort();
        }
    }

    /// Checks a mail from a peer: the workspace, `from_user` = the roster's account of the channel's
    /// machine, `from` names that machine (one of its agents, the machine itself, or its member as a
    /// person), the sizes and text rules, and the kind: a peer sends only `status`, `question` and
    /// `reply` (a reply must answer mail this machine sent there); `result`, `escalation` and `task`
    /// are written by the requester's machine itself. The one exception is a notice about mail this
    /// machine sent there (`escalation` from the machine itself with a fixed body).
    ///
    /// Mail is solicited (delivered without the grant's hold) when it replies to mail this machine
    /// sent to that machine, or when it is about a task this machine gave to that machine: the task is
    /// not final, `to` is the task's requester, `from` is the task's worker and the kind is `question`,
    /// `status` or `reply`.
    fn check_peer_mail(&self, ws: &WorkspaceId, c: &PeerCaller, mail: &Mail) -> Result<PeerMail, PeerError> {
        if &mail.workspace != ws {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "the mail is for another workspace",
            ));
        }
        if mail.from_user != c.user {
            return Err(forbidden("from_user is not the account of the sending machine"));
        }
        if !names_machine(&mail.from, c) {
            return Err(forbidden("from does not name an agent of the sending machine"));
        }
        mail.check_limits().map_err(PeerError::from)?;
        let st = self.state();
        let w = st
            .workspaces
            .get(ws)
            .ok_or_else(|| PeerError::new(ErrorCode::NotFound, "no such workspace"))?;
        let ours_to_them = |r: &smurg_proto::ids::MailId| {
            w.mail_get(&MailKey { id: *r, from: None }).is_some_and(|rec| {
                rec.outbox
                    .as_ref()
                    .is_some_and(|o| o.machines.contains(&c.machine.machine_id))
            })
        };
        match mail.kind {
            MailKind::Status | MailKind::Question => {}
            MailKind::Reply => {
                if !mail.reply_to.is_some_and(|r| ours_to_them(&r)) {
                    return Err(forbidden(
                        "a reply must answer mail this machine sent to yours (reply_to)",
                    ));
                }
            }
            MailKind::Escalation => {
                let notice = mail.from == Address::Machine(c.machine.name.clone())
                    && mail.reply_to.is_some_and(|r| ours_to_them(&r))
                    && crate::mail::is_notice(&mail.body);
                if !notice {
                    return Err(forbidden(
                        "another machine may not send escalation mail; its owner's machine writes it",
                    ));
                }
                return Ok(PeerMail::Notice);
            }
            MailKind::Result | MailKind::Task => {
                return Err(forbidden(
                    "another machine may not send result or task mail: results come with the task's update",
                ));
            }
        }
        let about_our_task = mail.task.is_some_and(|t| {
            w.tasks.iter().any(|r| {
                r.task.id == t
                    && r.task.on_machine == c.machine.machine_id
                    && r.requester_machine.is_none()
                    && !r.task.state.is_final()
                    && r.task.from == mail.to
                    && r.task.session.as_ref() == Some(&mail.from)
            })
        });
        let reply_to_ours = mail.kind == MailKind::Reply
            && mail
                .reply_to
                .is_some_and(|r| replies_to_our_mail(w, &r, &c.machine.machine_id, &mail.to));
        Ok(PeerMail::Deliver(about_our_task || reply_to_ours))
    }

    fn check_peer_task(&self, ws: &WorkspaceId, c: &PeerCaller, spec: &TaskSpec) -> Result<(), PeerError> {
        if &spec.workspace != ws {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "the task is for another workspace",
            ));
        }
        if spec.from_user != c.user {
            return Err(forbidden("from_user is not the account of the sending machine"));
        }
        if !names_machine(&spec.from, c) {
            return Err(forbidden("from does not name an agent of the sending machine"));
        }
        if spec.spec.len() > MAX_TASK_SPEC {
            return Err(PeerError::new(ErrorCode::TooLarge, "the task is too long"));
        }
        if !is_clean_line(&spec.title, MAX_LINE_CHARS) || !is_clean_text(&spec.spec) {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "the task's title must be one line of at most 200 characters, and neither title nor spec may have control characters",
            ));
        }
        if spec.spec.trim().is_empty() {
            return Err(PeerError::new(ErrorCode::BadRequest, "the task is empty"));
        }
        // The session id is checked when the spec is decoded; the name must be a session name.
        if let Some(a) = &spec.to_agent
            && smurg_proto::types::validate_name(&a.name).is_err()
        {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "the task's agent is not a session name",
            ));
        }
        let st = self.state();
        if let Some(w) = st.workspaces.get(ws)
            && let Some(t) = w.tasks.iter().find(|t| t.task.id == spec.id)
            && t.requester_machine != Some(c.machine.machine_id)
        {
            return Err(PeerError::new(ErrorCode::Conflict, "a task with that id exists"));
        }
        Ok(())
    }

    /// A `TaskUpdate` from `from`: only for a task this machine offered to that machine, never back to
    /// `offered`, and never after a final state. Returns the task when the update made it final (its
    /// requester is then told).
    fn apply_task_update(
        &self,
        ws: &WorkspaceId,
        from: &Machine,
        up: TaskUpdate,
    ) -> Result<Option<Task>, PeerError> {
        if up.state == TaskState::Offered {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "a task update cannot say offered",
            ));
        }
        if up.result.as_ref().is_some_and(|r| r.body.len() > MAX_MAIL_BODY) {
            return Err(PeerError::new(ErrorCode::TooLarge, "the result is too long"));
        }
        if up.result.as_ref().is_some_and(|r| !is_clean_text(&r.body)) {
            return Err(PeerError::new(
                ErrorCode::BadRequest,
                "the result has control characters",
            ));
        }
        let task = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| PeerError::new(ErrorCode::NotFound, "no such workspace"))?;
            let rec = w
                .task_mut(&up.id)
                .filter(|r| r.task.on_machine == from.machine_id && r.requester_machine.is_none())
                .ok_or_else(|| {
                    forbidden("no task of this machine was offered to your machine with that id")
                })?;
            let cur = rec.task.state;
            let allowed = match cur {
                TaskState::Offered => true,
                TaskState::Held => matches!(
                    up.state,
                    TaskState::Running | TaskState::Refused | TaskState::Failed
                ),
                TaskState::Running => {
                    matches!(up.state, TaskState::Done | TaskState::Failed | TaskState::Lost)
                }
                _ => false,
            };
            if !allowed {
                return Ok(None);
            }
            rec.task.state = up.state;
            // The worker's address must name the worker's machine.
            if let Some(Address::Agent { machine, .. }) = &up.session
                && machine == &from.name
            {
                rec.task.session = up.session.clone();
            }
            if up.result.is_some() {
                rec.task.result = up.result;
            }
            // Taken only from a machine of this account (`task_final_note` checks whose machine it
            // is before it reads it).
            if up.for_member.is_some() {
                rec.worker_for_member = up.for_member;
            }
            rec.task.updated_at = util::now_ms();
            let t = rec.task.clone();
            self.save_task(w, &up.id);
            t
        };
        self.publish_task(*ws, &task);
        Ok(task.state.is_final().then_some(task))
    }

    // --- the outbox ---------------------------------------------------------------------------------

    /// The outbox mail still to send to one machine, oldest first.
    pub(crate) fn outbox_for(&self, ws: &WorkspaceId, m: &MachineId) -> Vec<Mail> {
        let st = self.state();
        let Some(w) = st.workspaces.get(ws) else {
            return Vec::new();
        };
        let mut v: Vec<&MailRec> = w
            .mail
            .iter()
            .filter(|r| {
                r.outbox
                    .as_ref()
                    .is_some_and(|o| o.machines.contains(m) && !o.acked.contains(m) && !o.refused.contains(m))
            })
            .collect();
        v.sort_by_key(|r| r.seq);
        v.into_iter().map(|r| r.mail.clone()).collect()
    }

    /// A machine refused an outbox mail for good: it is not sent again, and the agent that sent it is
    /// told so (a local mail from this machine).
    pub(crate) fn outbox_refused(&self, ws: &WorkspaceId, mail: &Mail, m: MachineId, why: &str) {
        let (sender, machine_name, me_user) = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(ws) else {
                return;
            };
            let name = w
                .roster
                .machine(&m)
                .map(|x| x.name.clone())
                .unwrap_or_else(|| m.to_string());
            let me = w.my_user(&self.machine_id()).unwrap_or_else(crate::local_user);
            let Some(r) = w.mail_mut(&mail.id) else { return };
            let Some(o) = r.outbox.as_mut() else { return };
            if o.refused.contains(&m) {
                return;
            }
            o.refused.push(m);
            let sender = r.sender;
            self.save_mail(
                w,
                &MailKey {
                    id: mail.id,
                    from: None,
                },
            );
            (sender, name, me)
        };
        eprintln!("smurg daemon: {machine_name} refused mail {}: {why}", mail.id);
        let Some(sender) = sender else { return };
        let note = Mail {
            id: MailId::derive(
                &self.machine_id().to_string(),
                &format!("undeliverable:{}:{m}", mail.id),
            ),
            workspace: *ws,
            from: Address::Machine(self.name_in_ws(ws)),
            from_user: me_user,
            to: Address::Session(sender),
            kind: MailKind::Escalation,
            subject: smurg_proto::types::clip_line(
                &format!("Not delivered: {}", mail.subject),
                MAX_LINE_CHARS,
            ),
            body: format!(
                "smurg could not deliver your mail {} to {} on {machine_name}: {}. It will not be sent again.",
                mail.id,
                mail.to,
                crate::peers::clip(why)
            ),
            reply_to: Some(mail.id),
            thread: Some(mail.thread.unwrap_or(mail.id)),
            task: mail.task,
            created_at: util::now_ms(),
            for_member: false,
        };
        let _ = self.send_mail(ws, note, None);
    }

    /// The task updates still to send to a requester's machine.
    pub(crate) fn task_updates_for(&self, ws: &WorkspaceId, m: &MachineId) -> Vec<(TaskId, TaskUpdate)> {
        let st = self.state();
        let Some(w) = st.workspaces.get(ws) else {
            return Vec::new();
        };
        w.tasks
            .iter()
            .filter(|t| t.update_pending && t.requester_machine.as_ref() == Some(m))
            .map(|t| {
                (
                    t.task.id,
                    TaskUpdate {
                        id: t.task.id,
                        state: t.task.state,
                        session: t.task.session.clone(),
                        result: t.task.result.clone(),
                        updated_at: t.task.updated_at,
                        for_member: t.worker_is_member(w, &self.machine_id),
                        // Told in the answer to the offer; a later update changes nothing there.
                        cannot_wake: false,
                    },
                )
            })
            .collect()
    }

    /// The requester's machine took an update (as of `at`).
    pub(crate) fn task_update_acked(&self, ws: &WorkspaceId, id: &TaskId, at: u64) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(ws) else {
            return;
        };
        if let Some(r) = w.task_mut(id)
            && r.task.updated_at == at
            && r.update_pending
        {
            r.update_pending = false;
            self.save_task(w, id);
        }
    }

    // --- remote terminals this machine's app watches --------------------------------------------------

    /// Output of a remote terminal (from the peer's `Output` events) to this machine's viewers.
    pub(crate) fn remote_output(
        &self,
        ws: &WorkspaceId,
        m: MachineId,
        s: SessionId,
        offset: u64,
        data: Vec<u8>,
    ) {
        if data.len() > MAX_OUTPUT_CHUNK {
            eprintln!("smurg daemon: dropped an output chunk over 64 KiB from {m}");
            return;
        }
        if let Some(tx) = lock(&self.net.views).get(&(*ws, m, s)) {
            let _ = tx.send(Arc::new(Chunk { offset, data }));
        }
    }

    /// Subscribes to a remote terminal's output (made on the first viewer).
    pub(crate) fn remote_view(
        &self,
        ws: WorkspaceId,
        m: MachineId,
        s: SessionId,
    ) -> broadcast::Receiver<Arc<Chunk>> {
        let mut v = lock(&self.net.views);
        v.entry((ws, m, s))
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe()
    }

    /// A viewer of a remote terminal went away: when it was the last one, the peer is told to stop.
    pub(crate) fn remote_view_left(self: &Arc<Self>, ws: WorkspaceId, m: MachineId, s: SessionId) {
        let last = {
            let mut v = lock(&self.net.views);
            match v.get(&(ws, m, s)) {
                Some(tx) if tx.receiver_count() == 0 => {
                    v.remove(&(ws, m, s));
                    true
                }
                _ => false,
            }
        };
        if last {
            let d = self.clone();
            tokio::spawn(async move {
                let _ = d
                    .peer_call(
                        &ws,
                        &m,
                        PeerReq::Detach { session: s },
                        std::time::Duration::from_secs(10),
                    )
                    .await;
            });
        }
    }

    /// Refuses removing a worktree a live session runs in (unless forced): the session's folder and
    /// the worktree's are compared as real paths.
    pub(crate) async fn worktree_in_use(
        &self,
        ws: &WorkspaceId,
        name: &str,
        force: bool,
    ) -> crate::ApiResult<()> {
        if force {
            return Ok(());
        }
        let folder = self.folder_of(ws)?;
        let target = worktree::worktree_path(&folder, name);
        let target = crate::os::canonicalize_async(&target).await.unwrap_or(target);
        let live: std::collections::HashSet<smurg_proto::ids::SessionId> = self
            .all_sessions()
            .iter()
            .filter(|s| !s.pty.has_exited() && &s.workspace == ws)
            .map(|s| s.id)
            .collect();
        let cwds: Vec<std::path::PathBuf> = self
            .state()
            .workspaces
            .get(ws)
            .map(|w| {
                w.sessions
                    .iter()
                    .filter(|r| live.contains(&r.info.id))
                    .map(|r| r.cwd.clone())
                    .collect()
            })
            .unwrap_or_default();
        for c in cwds {
            let c = crate::os::canonicalize_async(&c).await.unwrap_or(c);
            if c.starts_with(&target) {
                return Err(crate::ApiError::conflict(format!(
                    "a session runs in the worktree {name:?} (use force to remove it anyway)"
                )));
            }
        }
        Ok(())
    }

    /// Mail in the outbox for a machine the roster no longer lists is failed: it is not sent again and
    /// the agent that sent it is told.
    pub(crate) fn outbox_sweep(&self, ws: &WorkspaceId) {
        let gone: Vec<(Mail, MachineId)> = {
            let st = self.state();
            let Some(w) = st.workspaces.get(ws) else { return };
            w.mail
                .iter()
                .filter_map(|r| r.outbox.as_ref().map(|o| (r, o)))
                .flat_map(|(r, o)| {
                    o.machines
                        .iter()
                        .filter(|m| {
                            !o.acked.contains(m) && !o.refused.contains(m) && w.roster.machine(m).is_none()
                        })
                        .map(|m| (r.mail.clone(), *m))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        for (mail, m) in gone {
            self.outbox_refused(ws, &mail, m, "that machine is no longer in the workspace");
        }
    }
}

/// True when `from` names the sending machine: one of its agents, the machine itself, or its member
/// as a person.
fn names_machine(from: &Address, c: &PeerCaller) -> bool {
    match from {
        Address::Agent { machine, session } => machine == &c.machine.name && validate_name(session).is_ok(),
        Address::Machine(name) => name == &c.machine.name,
        Address::MachineId(id) => id == &c.machine.machine_id,
        Address::Person(name) => name == &c.member_name,
        Address::Session(_) => false,
    }
}

/// True when `r` is a mail this machine sent to machine `m`, from the address the reply goes to.
fn replies_to_our_mail(w: &Ws, r: &MailId, m: &MachineId, to: &Address) -> bool {
    w.mail.iter().any(|rec| {
        &rec.mail.id == r
            && rec.outbox.as_ref().is_some_and(|o| o.machines.contains(m))
            && &rec.mail.from == to
    })
}
