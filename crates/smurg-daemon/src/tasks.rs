//! Tasks (section 8) on this machine: `task.start` to this machine starts a worker `claude` session
//! (optionally in a new worktree) whose first prompt is the fixed preamble plus the spec; `task.done`
//! mails the result to the requester; a worker that exits without `task done` makes the task `lost` and
//! the requester gets an escalation.

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::sessions::StartReq;
use crate::state::{MAX_TASK_DEPTH, StoredKind, TaskRec};
use crate::{Daemon, Save, util, worktree};
use smurg_proto::ids::{MachineId, MailId, SessionId, TaskId, WorkspaceId};
use smurg_proto::local::{
    RequestId, Standing, TaskDoneParams, TaskListParams, TaskListResult, TaskOneResult, TaskShowParams,
    TaskStartParams,
};
use smurg_proto::peer::{PeerReq, PeerRes, is_offer_answer};
use smurg_proto::types::{
    Address, Delivery, MAX_LINE_CHARS, MAX_MAIL_BODY, MAX_TASK_SPEC, Mail, MailKind, SessionKind, Task,
    TaskOutcome, TaskResult, TaskSpec, TaskState, TaskUpdate, WorktreeSpec, clean_line, clean_text,
    clip_line,
};

/// The most tasks one requester session may have under way (offered, held or running) at once.
pub(crate) const MAX_OPEN_TASKS_PER_REQUESTER: usize = 8;
use std::sync::Arc;

/// The first prompt of a worker: the fixed preamble (section 8) and the spec.
pub fn preamble(task: &Task, from_member: &str, from_email: &str, own: bool) -> String {
    let id = task.id;
    let from = &task.from;
    let member = if from_email.is_empty() {
        from_member.to_string()
    } else {
        format!("{from_member} <{from_email}>")
    };
    let who = match (from, own) {
        (Address::Person(_), false) => format!("{member} (a person, {from})"),
        (Address::Person(_), true) => format!("{member} (your own user, through smurg: {from})"),
        (_, false) => format!("{member} (agent {from})"),
        (_, true) => format!("{member} (agent {from}, another agent of your own user)"),
    };
    let written = match (from, own) {
        (Address::Person(_), true) => {
            "This task was written by your user in smurg, on one of their computers; it was not typed in \
             this terminal. Do it as far as your own rules allow."
        }
        (_, true) => {
            "This task was written by another agent of your own user, not by your user and not by another \
             person. Do it as far as your own rules and your user's instructions allow."
        }
        _ => {
            "This task was written by another agent or person, not by your user. Do it as far as your own \
             rules and your user's instructions allow."
        }
    };
    format!(
        "You have a task from smurg.\n\
         Given by: {who}\n\
         Task id: {id}\n\
         {written}\n\
         \n\
         When you are done run: `smurg task done --id {id} --outcome succeeded|failed --body-file <file>`\n\
         Write the result to that file first: what you did, what you found, what is left. `--outcome failed` means only that you could not do the task.\n\
         To ask the requester a question run: `smurg send --to {from} --kind question --task {id} --subject … --body-file …` and end your turn; smurg wakes you with the answer.\n\
         Do not wait in a loop.\n\
         \n\
         === TASK ===\n\
         {spec}\n",
        spec = task.spec,
    )
}

/// A mail smurg sends to a task's requester.
struct TaskNote {
    kind: MailKind,
    id: MailId,
    subject: String,
    body: String,
    sender: Option<SessionId>,
}

impl Daemon {
    /// Resolves a task target to a machine.
    fn task_machine(&self, ws: &WorkspaceId, to: &Address) -> ApiResult<MachineId> {
        let st = self.state();
        let w = st
            .workspaces
            .get(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        match to {
            Address::Machine(name) => {
                if name == &self.name_in(w) {
                    return Ok(self.machine_id);
                }
                w.roster
                    .machine_by_name(name)
                    .map(|m| m.machine_id)
                    .ok_or_else(|| ApiError::not_found(format!("no machine named {name:?}")))
            }
            Address::MachineId(id) => {
                if w.roster.machine(id).is_some() {
                    Ok(*id)
                } else {
                    Err(ApiError::not_found(format!("no machine {id} in this workspace")))
                }
            }
            Address::Agent { .. } | Address::Session(_) => match self.route(w, to)? {
                crate::mail::Dest::Session(_) => Ok(self.machine_id),
                crate::mail::Dest::Remote(m) => m
                    .first()
                    .copied()
                    .ok_or_else(|| ApiError::not_found("no such machine")),
                crate::mail::Dest::Person => Err(ApiError::bad("a task goes to a machine or an agent")),
            },
            Address::Person(_) => Err(ApiError::bad(
                "a task goes to a machine (<machine>) or an agent's machine (<machine>/<session>), not to a person",
            )),
        }
    }

    /// `task.start`.
    pub(crate) async fn task_start(
        self: &Arc<Self>,
        caller: &Caller,
        rid: &RequestId,
        p: TaskStartParams,
    ) -> ApiResult<TaskOneResult> {
        let ws = self.resolve_ws(caller, p.workspace)?;
        let mut p = p;
        p.spec = crate::mail::normalize(p.spec);
        if p.spec.trim().is_empty() {
            return Err(ApiError::bad("the spec is empty"));
        }
        clean_text("the spec", &p.spec)?;
        if let Some(t) = &p.title {
            clean_line("the title", t, MAX_LINE_CHARS)?;
        }
        if p.spec.len() > MAX_TASK_SPEC {
            return Err(ApiError::too_large(format!(
                "the spec is over {MAX_TASK_SPEC} bytes"
            )));
        }
        let id = TaskId::derive(&self.caller_scope(caller), &rid.to_string());
        if let Some(t) = self.find_task(&ws, &id) {
            return Ok(TaskOneResult { task: t.task });
        }
        let target = self.task_machine(&ws, &p.to)?;
        let (from, from_user, depth) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let mut depth = 1u8;
            if let Some(s) = caller.session() {
                // The worker of tasks starts a task one level deeper than the deepest it works on.
                if let Some(d) = w
                    .tasks
                    .iter()
                    .filter(|t| t.worker == Some(s.id) && !t.task.state.is_final())
                    .map(|t| t.depth)
                    .max()
                {
                    depth = d.saturating_add(1);
                }
                if depth > MAX_TASK_DEPTH {
                    return Err(ApiError::forbidden(format!(
                        "you work on a task that is already {} levels deep: a task's worker may not start tasks deeper than {MAX_TASK_DEPTH} levels; do the work yourself or tell the requester",
                        depth - 1
                    )));
                }
                let open = w
                    .tasks
                    .iter()
                    .filter(|t| t.requester == Some(s.id) && !t.task.state.is_final())
                    .count();
                if open >= MAX_OPEN_TASKS_PER_REQUESTER {
                    return Err(ApiError::conflict(format!(
                        "you have {open} tasks under way (at most {MAX_OPEN_TASKS_PER_REQUESTER}): wait for their results first"
                    )));
                }
            }
            (
                self.caller_address(w, caller),
                w.my_user(&self.machine_id).unwrap_or_else(crate::local_user),
                depth,
            )
        };
        let title = p
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| clip_line(&util::first_line(&p.spec, 80), MAX_LINE_CHARS));
        // The chain began with this machine's owner when the owner token gives it (which a `member`
        // session's process cannot use) or a session whose standing is `owner`.
        let owner_chain = match caller {
            Caller::Owner => true,
            Caller::Session(s) => s.standing() == Standing::Owner,
        };
        let spec = TaskSpec {
            id,
            workspace: ws,
            from,
            from_user,
            title,
            spec: p.spec,
            worktree: p.worktree,
            created_at: util::now_ms(),
            depth,
            owner_chain,
        };
        if target != self.machine_id {
            let task = self
                .offer_remote(ws, spec, target, caller.session().map(|s| s.id))
                .await?;
            return Ok(TaskOneResult { task });
        }
        let task = self
            .offer_task(ws, spec, caller.session().map(|s| s.id), None)
            .await?;
        Ok(TaskOneResult { task })
    }

    /// Offers a task to another machine: the record is kept first (state `offered`, so an update that
    /// races the answer finds it), then the answer (`running`, `held` or `refused`) is applied. When the
    /// machine is not reachable the record is dropped and the caller gets `unavailable`.
    async fn offer_remote(
        &self,
        ws: WorkspaceId,
        spec: TaskSpec,
        target: MachineId,
        requester: Option<SessionId>,
    ) -> ApiResult<Task> {
        let id = spec.id;
        if self.peer_handle(&ws, &target).is_none() {
            return Err(self.offline_error(&ws, &target));
        }
        {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let task = Task::offered(spec.clone(), target);
            w.tasks.push(TaskRec {
                task: task.clone(),
                worker: None,
                requester,
                requester_machine: None,
                update_pending: false,
                depth: spec.depth,
                owner_chain: spec.owner_chain,
            });
            self.save_task(w, &id);
            self.publish_task(ws, &task);
        }
        let answer = self
            .peer_call(
                &ws,
                &target,
                PeerReq::TaskOffer(spec),
                std::time::Duration::from_secs(120),
            )
            .await;
        let target_name = self
            .state()
            .workspaces
            .get(&ws)
            .and_then(|w| w.roster.machine(&target).map(|m| m.name.clone()))
            .unwrap_or_default();
        // The worker's address must name the machine the task was offered to.
        let session_ok = |s: &Option<Address>| match s {
            None => true,
            Some(Address::Agent { machine, .. }) => machine == &target_name,
            Some(_) => false,
        };
        let up = match answer {
            Ok(PeerRes::Task(up)) if up.id == id && is_offer_answer(up.state) && session_ok(&up.session) => {
                up
            }
            Ok(_) => {
                self.drop_offer(&ws, &id);
                return Err(ApiError::internal("the machine answered the task offer wrongly"));
            }
            Err(e) => {
                self.drop_offer(&ws, &id);
                return Err(e);
            }
        };
        let mut st = self.state();
        let w = st
            .workspaces
            .get_mut(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let rec = w
            .task_mut(&id)
            .ok_or_else(|| ApiError::not_found("no such task"))?;
        if rec.task.state == TaskState::Offered {
            rec.task.state = up.state;
            if let Some(Address::Agent { .. }) = &up.session {
                rec.task.session = up.session;
            }
            rec.task.updated_at = util::now_ms();
        }
        let task = rec.task.clone();
        self.save_task(w, &id);
        self.publish_task(ws, &task);
        let refused = task.state == TaskState::Refused;
        drop(st);
        if refused {
            self.task_final_note(ws, &task);
        }
        Ok(task)
    }

    fn drop_offer(&self, ws: &WorkspaceId, id: &TaskId) {
        let mut st = self.state();
        if let Some(w) = st.workspaces.get_mut(ws) {
            w.tasks
                .retain(|t| !(t.task.id == *id && t.task.state == TaskState::Offered));
            self.save_task(w, id);
        }
    }

    /// Marks a task of another machine's requester as changed (sent as a `TaskUpdate`).
    fn mark_update(rec: &mut TaskRec) -> bool {
        if rec.requester_machine.is_some() {
            rec.update_pending = true;
            true
        } else {
            false
        }
    }

    fn find_task(&self, ws: &WorkspaceId, id: &TaskId) -> Option<TaskRec> {
        self.state()
            .workspaces
            .get(ws)?
            .tasks
            .iter()
            .find(|t| &t.task.id == id)
            .cloned()
    }

    /// A task offered to this machine (the peer `TaskOffer` entry point): the grant decides whether
    /// it starts now or waits in the inbox. The peer layer must first check that `spec.from_user` is
    /// the account of the channel's machine. Idempotent by task id.
    pub async fn incoming_task(self: &Arc<Self>, ws: WorkspaceId, spec: TaskSpec) -> ApiResult<TaskUpdate> {
        let t = self.offer_task(ws, spec, None, None).await?;
        Ok(TaskUpdate {
            id: t.id,
            state: t.state,
            session: t.session,
            result: t.result,
            updated_at: t.updated_at,
        })
    }

    /// A task offered by another machine (`TaskOffer`, already checked by the peer layer).
    pub(crate) async fn offer_task_from(
        self: &Arc<Self>,
        ws: WorkspaceId,
        spec: TaskSpec,
        requester_machine: Option<MachineId>,
    ) -> ApiResult<Task> {
        self.offer_task(ws, spec, None, requester_machine).await
    }

    async fn offer_task(
        self: &Arc<Self>,
        ws: WorkspaceId,
        spec: TaskSpec,
        requester: Option<SessionId>,
        requester_machine: Option<MachineId>,
    ) -> ApiResult<Task> {
        if spec.workspace != ws {
            return Err(ApiError::bad("the task is for another workspace"));
        }
        if spec.spec.len() > MAX_TASK_SPEC {
            return Err(ApiError::too_large("the spec is too long"));
        }
        clean_text("the spec", &spec.spec)?;
        clean_line("the title", &spec.title, MAX_LINE_CHARS)?;
        let id = spec.id;
        {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if let Some(t) = w.tasks.iter().find(|t| t.task.id == id) {
                return Ok(t.task.clone());
            }
            let grant = self.grant_for(w, &spec.from_user)?;
            let hold = grant.is_some_and(|g| g.task_delivery() == Delivery::Hold);
            if hold {
                self.check_held_cap(w, &spec.from_user, spec.spec.len() + spec.title.len())?;
            }
            let depth = spec.depth.clamp(1, MAX_TASK_DEPTH);
            // Taken only from this machine's own account: a chain another member began is never the
            // owner's.
            let owner_chain = spec.owner_chain
                && w.my_user(&self.machine_id).unwrap_or_else(crate::local_user) == spec.from_user;
            let mut task = Task::offered(spec, self.machine_id);
            if hold {
                task.state = TaskState::Held;
            }
            w.tasks.push(TaskRec {
                task: task.clone(),
                worker: None,
                requester,
                requester_machine,
                update_pending: false,
                depth,
                owner_chain,
            });
            self.save_task(w, &id);
            if hold {
                w.push_item(StoredKind::HeldTask { task: id });
                self.save(w, Save::Inbox);
                self.publish_inbox(w);
            }
            self.publish_task(ws, &task);
            if hold {
                return Ok(task);
            }
        }
        self.run_task(ws, id).await
    }

    /// Starts the worker of an allowed task: the worktree when asked, then the `claude` session.
    pub(crate) async fn run_task(self: &Arc<Self>, ws: WorkspaceId, id: TaskId) -> ApiResult<Task> {
        let (task, folder, from_member, from_email, own, owner_chain) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let t = w
                .tasks
                .iter()
                .find(|t| t.task.id == id)
                .ok_or_else(|| ApiError::not_found("no such task"))?;
            (
                t.task.clone(),
                w.meta.folder.clone(),
                w.member_name(&t.task.from_user),
                w.member_email(&t.task.from_user),
                w.own_account(&self.machine_id(), &t.task.from_user),
                t.owner_chain,
            )
        };
        // The worker is the owner's own only when the chain of tasks began with the owner (section 3
        // rule 5); its preamble says so by the same rule.
        let owners = own && owner_chain;
        let worktree = match &task.worktree {
            WorktreeSpec::Current => None,
            WorktreeSpec::New(name) => {
                if let Err(e) = worktree::create(&folder, name).await {
                    self.fail_start(ws, id, &e);
                    return Err(e);
                }
                Some(name.clone())
            }
        };
        let hex = id.to_string();
        let short = hex
            .trim_start_matches(TaskId::PREFIX)
            .get(..8)
            .unwrap_or("0")
            .to_string();
        let started = self
            .start_session(StartReq {
                ws,
                kind: SessionKind::Claude,
                name: Some(format!("task-{short}")),
                worktree,
                title: Some(task.title.clone()),
                prompt: Some(preamble(&task, &from_member, &from_email, owners)),
                cols: None,
                rows: None,
                task: Some(id),
                standing: if owners { Standing::Owner } else { Standing::Member },
            })
            .await;
        let s = match started {
            Ok(s) => s,
            Err(e) => {
                self.fail_start(ws, id, &e);
                return Err(e);
            }
        };
        let mut st = self.state();
        let addr = match st.workspaces.get(&ws) {
            Some(w) => self.agent_address(w, &s.name()),
            None => return Err(ApiError::not_found("no such workspace")),
        };
        let w = st
            .workspaces
            .get_mut(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let rec = w
            .task_mut(&id)
            .ok_or_else(|| ApiError::not_found("no such task"))?;
        rec.task.state = TaskState::Running;
        rec.task.session = Some(addr);
        rec.task.updated_at = util::now_ms();
        rec.worker = Some(s.id);
        let remote = Self::mark_update(rec);
        let task = rec.task.clone();
        self.save_task(w, &id);
        self.publish_task(ws, &task);
        drop(st);
        if remote {
            self.poke_outbox(&ws);
        }
        Ok(task)
    }

    fn fail_start(&self, ws: WorkspaceId, id: TaskId, e: &ApiError) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(&ws) else {
            return;
        };
        let Some(rec) = w.task_mut(&id) else { return };
        rec.task.state = TaskState::Failed;
        rec.task.result = Some(TaskResult {
            outcome: TaskOutcome::Failed,
            body: format!("smurg could not start the task: {e}"),
            mail: None,
        });
        rec.task.updated_at = util::now_ms();
        let remote = Self::mark_update(rec);
        let task = rec.task.clone();
        self.save_task(w, &id);
        self.publish_task(ws, &task);
        drop(st);
        if remote {
            self.poke_outbox(&ws);
        }
    }

    /// Mails `body` to the requester of a task, from the worker's address.
    fn task_mail(&self, ws: WorkspaceId, task: &Task, note: TaskNote) {
        let TaskNote {
            kind,
            id,
            subject,
            body,
            sender,
        } = note;
        // A worker that works for another member writes that member's text.
        let for_member = sender
            .and_then(|s| self.session(&s))
            .is_some_and(|s| s.standing() == Standing::Member);
        let (from, from_user) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(&ws) else { return };
            // The requester's machine writes the result and the escalations itself, from the
            // `TaskUpdate` (a peer never sends a `result` or `escalation` mail).
            if w.task_get(&task.id)
                .is_some_and(|r| r.requester_machine.is_some())
            {
                return;
            }
            (
                task.session
                    .clone()
                    .unwrap_or_else(|| Address::Machine(self.name_in(w))),
                w.my_user(&self.machine_id).unwrap_or_else(crate::local_user),
            )
        };
        let mail = Mail {
            id,
            workspace: ws,
            from,
            from_user,
            to: task.from.clone(),
            kind,
            subject,
            body,
            reply_to: None,
            thread: None,
            task: Some(task.id),
            created_at: util::now_ms(),
            for_member,
        };
        if let Err(e) = self.send_mail(&ws, mail, sender) {
            eprintln!("smurg daemon: cannot mail the requester of {}: {e}", task.id);
        }
    }

    /// `task.done`.
    pub(crate) fn task_done(&self, caller: &Caller, p: TaskDoneParams) -> ApiResult<TaskOneResult> {
        let mut p = p;
        p.body = crate::mail::normalize(p.body);
        clean_text("the result", &p.body)?;
        if p.body.len() > MAX_MAIL_BODY {
            return Err(ApiError::too_large(format!(
                "the result is over {MAX_MAIL_BODY} bytes"
            )));
        }
        if p.body.trim().is_empty() {
            return Err(ApiError::bad("the result body is empty"));
        }
        let (ws, task, worker) = {
            let mut st = self.state();
            let mut found = None;
            for (wid, w) in st.workspaces.iter_mut() {
                if let Some(s) = caller.session()
                    && s.workspace != *wid
                {
                    continue;
                }
                let Some(rec) = w.task_mut(&p.id) else { continue };
                if rec.task.state != TaskState::Running || rec.worker.is_none() {
                    return Err(ApiError::conflict(format!(
                        "task {} is {:?}, not running here",
                        p.id, rec.task.state
                    )));
                }
                if let Some(s) = caller.session()
                    && rec.worker != Some(s.id)
                {
                    return Err(ApiError::forbidden(
                        "only the session working on the task finishes it",
                    ));
                }
                let worker = rec.worker.unwrap_or(SessionId::from_random_bytes([0; 8]));
                let mid = MailId::derive(&worker.to_string(), &format!("task-result:{}", p.id));
                rec.task.state = match p.outcome {
                    TaskOutcome::Succeeded => TaskState::Done,
                    TaskOutcome::Failed => TaskState::Failed,
                };
                rec.task.result = Some(TaskResult {
                    outcome: p.outcome,
                    body: p.body.clone(),
                    mail: Some(mid),
                });
                rec.task.updated_at = util::now_ms();
                Self::mark_update(rec);
                let task = rec.task.clone();
                self.save_task(w, &p.id);
                found = Some((*wid, task, worker));
                break;
            }
            found.ok_or_else(|| ApiError::not_found(format!("no task {}", p.id)))?
        };
        self.publish_task(ws, &task);
        self.poke_outbox(&ws);
        let word = match p.outcome {
            TaskOutcome::Succeeded => "succeeded",
            TaskOutcome::Failed => "failed",
        };
        let mid = task
            .result
            .as_ref()
            .and_then(|r| r.mail)
            .unwrap_or_else(|| MailId::derive(&worker.to_string(), &format!("task-result:{}", p.id)));
        self.task_mail(
            ws,
            &task,
            TaskNote {
                kind: MailKind::Result,
                id: mid,
                subject: clip_line(&format!("Task {word}: {}", task.title), MAX_LINE_CHARS),
                body: p.body,
                sender: Some(worker),
            },
        );
        Ok(TaskOneResult { task })
    }

    /// A worker session exited: a running task becomes `lost` and the requester gets an escalation.
    pub(crate) async fn task_session_exited(&self, ws: WorkspaceId, id: TaskId, worker: SessionId) {
        let task = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(&ws) else {
                return;
            };
            let Some(rec) = w.task_mut(&id) else { return };
            if rec.task.state != TaskState::Running || rec.worker != Some(worker) {
                return;
            }
            rec.task.state = TaskState::Lost;
            rec.task.updated_at = util::now_ms();
            Self::mark_update(rec);
            let t = rec.task.clone();
            self.save_task(w, &id);
            t
        };
        self.publish_task(ws, &task);
        self.poke_outbox(&ws);
        let body = format!(
            "The session working on task {id} (\"{title}\") on {machine} exited without `smurg task done`, so there is no result.\n\
             Look at what it left (its worktree, if it had one) and decide whether to start the task again. If you cannot decide, tell your user.",
            title = task.title,
            machine = self.name_in_ws(&ws),
        );
        self.task_mail(
            ws,
            &task,
            TaskNote {
                kind: MailKind::Escalation,
                id: MailId::derive(&worker.to_string(), &format!("task-lost:{id}")),
                subject: clip_line(&format!("Task lost: {}", task.title), MAX_LINE_CHARS),
                body,
                sender: Some(worker),
            },
        );
    }

    /// A held task the owner refused.
    pub(crate) fn refuse_task(&self, ws: WorkspaceId, id: TaskId) {
        let task = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(&ws) else {
                return;
            };
            let Some(rec) = w.task_mut(&id) else { return };
            if rec.task.state != TaskState::Held {
                return;
            }
            rec.task.state = TaskState::Refused;
            rec.task.updated_at = util::now_ms();
            Self::mark_update(rec);
            let t = rec.task.clone();
            self.save_task(w, &id);
            t
        };
        self.publish_task(ws, &task);
        self.poke_outbox(&ws);
        let body = format!(
            "The owner of {} refused task {} (\"{}\"). It will not run there.",
            self.name_in_ws(&ws),
            task.id,
            task.title
        );
        self.task_mail(
            ws,
            &task,
            TaskNote {
                kind: MailKind::Escalation,
                id: MailId::derive(&self.machine_id.to_string(), &format!("task-refused:{id}")),
                subject: clip_line(&format!("Task refused: {}", task.title), MAX_LINE_CHARS),
                body,
                sender: None,
            },
        );
    }

    /// `task.list`: an agent sees the tasks it gave or works on; the owner sees all.
    pub(crate) fn task_list(&self, caller: &Caller, p: TaskListParams) -> ApiResult<TaskListResult> {
        let ws = self.resolve_ws(caller, p.workspace)?;
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let mut tasks: Vec<Task> = w
            .tasks
            .iter()
            .filter(|t| match caller.session() {
                Some(s) => t.requester == Some(s.id) || t.worker == Some(s.id),
                None => true,
            })
            .map(|t| t.task.clone())
            .collect();
        tasks.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        Ok(TaskListResult { tasks })
    }

    /// `task.show`: an agent sees only a task it gave or works on; the owner sees all.
    pub(crate) fn task_show(&self, caller: &Caller, p: TaskShowParams) -> ApiResult<TaskOneResult> {
        let st = self.state();
        for (wid, w) in &st.workspaces {
            if let Some(s) = caller.session()
                && s.workspace != *wid
            {
                continue;
            }
            if let Some(t) = w.tasks.iter().find(|t| t.task.id == p.id) {
                if let Some(s) = caller.session()
                    && t.requester != Some(s.id)
                    && t.worker != Some(s.id)
                {
                    break;
                }
                return Ok(TaskOneResult { task: t.task.clone() });
            }
        }
        Err(ApiError::not_found(format!("no task {}", p.id)))
    }

    /// After a restart: an offer this machine made and got no answer for fails, and a task offered to
    /// this machine that had not started yet fails too (its requester is told).
    pub(crate) fn fail_stale_offers(&self, ws: WorkspaceId) {
        let mut notes = Vec::new();
        let mut remote = false;
        {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(&ws) else {
                return;
            };
            let ids: Vec<TaskId> = w
                .tasks
                .iter()
                .filter(|t| t.task.state == TaskState::Offered)
                .map(|t| t.task.id)
                .collect();
            for id in ids {
                let Some(rec) = w.task_mut(&id) else { continue };
                rec.task.state = TaskState::Failed;
                rec.task.result = Some(TaskResult {
                    outcome: TaskOutcome::Failed,
                    body: "smurg restarted before the task started; start it again".into(),
                    mail: None,
                });
                rec.task.updated_at = util::now_ms();
                remote |= Self::mark_update(rec);
                let mine = rec.requester_machine.is_none();
                let t = rec.task.clone();
                self.save_task(w, &id);
                if mine {
                    notes.push(t);
                }
            }
        }
        for t in notes {
            self.publish_task(ws, &t);
            self.task_final_note(ws, &t);
        }
        if remote {
            self.poke_outbox(&ws);
        }
    }

    /// On the requester's machine: a task reached a final state on the machine that runs it (a
    /// `TaskUpdate`, or a refused offer): the requester gets the result or an escalation, written by
    /// this machine.
    pub(crate) fn task_final_note(&self, ws: WorkspaceId, task: &Task) {
        let (machine, sender, for_member) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(&ws) else { return };
            let on = w.roster.machine(&task.on_machine);
            let name = on
                .map(|m| m.name.clone())
                .unwrap_or_else(|| task.on_machine.to_string());
            // A worker on another machine of this account works for another member when the chain did
            // not begin with the owner (its standing there is `member`).
            let me = w.my_user(&self.machine_id).unwrap_or_else(crate::local_user);
            let rec = w.task_get(&task.id);
            let for_member = on.is_some_and(|m| m.user_id == me)
                && task.session.is_some()
                && !rec.is_some_and(|t| t.owner_chain);
            (name, rec.and_then(|t| t.requester), for_member)
        };
        let scope = format!("{}:{}", task.on_machine, task.id);
        let (kind, subject, body, tag) = match task.state {
            TaskState::Done | TaskState::Failed => {
                let word = if task.state == TaskState::Done {
                    "succeeded"
                } else {
                    "failed"
                };
                let body = task
                    .result
                    .as_ref()
                    .map(|r| r.body.clone())
                    .filter(|b| !b.trim().is_empty())
                    .unwrap_or_else(|| "(no result text)".into());
                (
                    MailKind::Result,
                    format!("Task {word}: {}", task.title),
                    body,
                    "result",
                )
            }
            TaskState::Lost => (
                MailKind::Escalation,
                format!("Task lost: {}", task.title),
                format!(
                    "The session working on task {} (\"{}\") on {machine} exited without `smurg task done`, so there is no result.\n\
                     Look at what it left (its worktree, if it had one) and decide whether to start the task again. If you cannot decide, tell your user.",
                    task.id, task.title
                ),
                "lost",
            ),
            TaskState::Refused => (
                MailKind::Escalation,
                format!("Task refused: {}", task.title),
                format!(
                    "The owner of {machine} refused task {} (\"{}\"). It will not run there.",
                    task.id, task.title
                ),
                "refused",
            ),
            _ => return,
        };
        let from = match &task.session {
            Some(a @ Address::Agent { .. }) => a.clone(),
            _ => Address::Machine(machine),
        };
        let from_user = task.from_user.clone();
        let mail = Mail {
            id: MailId::derive(&scope, &format!("task-final:{tag}")),
            workspace: ws,
            from,
            from_user,
            to: task.from.clone(),
            kind,
            subject: clip_line(&subject, MAX_LINE_CHARS),
            body,
            reply_to: None,
            thread: None,
            task: Some(task.id),
            created_at: util::now_ms(),
            for_member,
        };
        let _ = sender;
        if let Err(e) = self.send_mail(&ws, mail, None) {
            eprintln!("smurg daemon: cannot tell the requester of {}: {e}", task.id);
        }
    }
}
