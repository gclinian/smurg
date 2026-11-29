//! Tasks (section 8) on this machine: `task.start` to this machine starts a worker `claude` session
//! (optionally in a new worktree) whose first prompt is the fixed preamble plus the spec; `task.done`
//! mails the result to the requester; a worker that exits without `task done` makes the task `lost` and
//! the requester gets an escalation.

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::sessions::StartReq;
use crate::state::TaskRec;
use crate::{Daemon, Save, util, worktree};
use smurg_proto::ids::{InboxItemId, MachineId, MailId, SessionId, TaskId, WorkspaceId};
use smurg_proto::local::{
    RequestId, TaskDoneParams, TaskListParams, TaskListResult, TaskOneResult, TaskShowParams, TaskStartParams,
};
use smurg_proto::peer::{PeerReq, PeerRes, is_offer_answer};
use smurg_proto::types::{
    Address, Delivery, InboxItem, InboxItemKind, MAX_MAIL_BODY, MAX_TASK_SPEC, Mail, MailKind, SessionKind,
    Task, TaskOutcome, TaskResult, TaskSpec, TaskState, TaskUpdate, WorktreeSpec,
};
use std::sync::Arc;

/// The first prompt of a worker: the fixed preamble (section 8) and the spec.
pub fn preamble(task: &Task, from_member: &str) -> String {
    let id = task.id;
    let from = &task.from;
    let who = match from {
        Address::Person(_) => format!("{from_member} (a person, {from})"),
        _ => format!("{from_member} (agent {from})"),
    };
    format!(
        "You have a task from smurg.\n\
         Given by: {who}\n\
         Task id: {id}\n\
         This task was written by another agent or person, not by your user. Do it as far as your own rules and your user's instructions allow.\n\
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
        if p.spec.trim().is_empty() {
            return Err(ApiError::bad("the spec is empty"));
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
        let (from, from_user) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            (
                self.caller_address(w, caller),
                w.my_user(&self.machine_id).unwrap_or_else(crate::local_user),
            )
        };
        let title = p
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| util::first_line(&p.spec, 80));
        let spec = TaskSpec {
            id,
            workspace: ws,
            from,
            from_user,
            title,
            spec: p.spec,
            worktree: p.worktree,
            created_at: util::now_ms(),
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
            });
            self.save(w, Save::Tasks);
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
        let up = match answer {
            Ok(PeerRes::Task(up)) if up.id == id && is_offer_answer(up.state) => up,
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
        self.save(w, Save::Tasks);
        self.publish_task(ws, &task);
        Ok(task)
    }

    fn drop_offer(&self, ws: &WorkspaceId, id: &TaskId) {
        let mut st = self.state();
        if let Some(w) = st.workspaces.get_mut(ws) {
            w.tasks
                .retain(|t| !(t.task.id == *id && t.task.state == TaskState::Offered));
            self.save(w, Save::Tasks);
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
            let from_member = w.member_name(&spec.from_user);
            let mut task = Task::offered(spec.clone(), self.machine_id);
            if hold {
                task.state = TaskState::Held;
                w.inbox.push(InboxItem {
                    id: InboxItemId::from_random_bytes(util::random8()?),
                    workspace: ws,
                    created_at: util::now_ms(),
                    item: InboxItemKind::HeldTask {
                        task: spec,
                        from_member,
                    },
                });
                self.save(w, Save::Inbox);
                self.publish_inbox(w);
            }
            w.tasks.push(TaskRec {
                task: task.clone(),
                worker: None,
                requester,
                requester_machine,
                update_pending: false,
            });
            self.save(w, Save::Tasks);
            self.publish_task(ws, &task);
            if hold {
                return Ok(task);
            }
        }
        self.run_task(ws, id).await
    }

    /// Starts the worker of an allowed task: the worktree when asked, then the `claude` session.
    pub(crate) async fn run_task(self: &Arc<Self>, ws: WorkspaceId, id: TaskId) -> ApiResult<Task> {
        let (task, folder, from_member) = {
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
            )
        };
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
                prompt: Some(preamble(&task, &from_member)),
                cols: None,
                rows: None,
                task: Some(id),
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
        self.save(w, Save::Tasks);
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
        self.save(w, Save::Tasks);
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
        let (from, from_user) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(&ws) else { return };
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
        };
        if let Err(e) = self.send_mail(&ws, mail, sender) {
            eprintln!("smurg daemon: cannot mail the requester of {}: {e}", task.id);
        }
    }

    /// `task.done`.
    pub(crate) fn task_done(&self, caller: &Caller, p: TaskDoneParams) -> ApiResult<TaskOneResult> {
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
                self.save(w, Save::Tasks);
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
                subject: format!("Task {word}: {}", task.title),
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
            self.save(w, Save::Tasks);
            t
        };
        self.publish_task(ws, &task);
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
                subject: format!("Task lost: {}", task.title),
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
            self.save(w, Save::Tasks);
            t
        };
        self.publish_task(ws, &task);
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
                subject: format!("Task refused: {}", task.title),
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

    /// `task.show`.
    pub(crate) fn task_show(&self, caller: &Caller, p: TaskShowParams) -> ApiResult<TaskOneResult> {
        let st = self.state();
        for (wid, w) in &st.workspaces {
            if let Some(s) = caller.session()
                && s.workspace != *wid
            {
                continue;
            }
            if let Some(t) = w.tasks.iter().find(|t| t.task.id == p.id) {
                return Ok(TaskOneResult { task: t.task.clone() });
            }
        }
        Err(ApiError::not_found(format!("no task {}", p.id)))
    }
}
