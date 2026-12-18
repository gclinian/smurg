//! Mail (section 8) on this machine: addresses, the mailbox of each session, ids from request ids,
//! `mail.send|check|reply|list`, the grant decision for incoming mail and held mail, the outbox for
//! mail to another machine (sent by the peer step), and what happens to mail whose reader is gone.

use crate::error::{ApiError, ApiResult};
use crate::sessions::Session;
use crate::state::{MailKey, MailRec, Outbox, StoredKind, Ws};
use crate::{Daemon, Save, lock, util};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, MailId, SessionId, TaskId, WorkspaceId};
use smurg_proto::local::{
    Event, MailCheckParams, MailCheckResult, MailEvent, MailListParams, MailListResult, MailReplyParams,
    MailSendParams, MailSendResult, RequestId, Standing,
};
use smurg_proto::types::{
    Address, Delivery, Grant, MAX_LINE_CHARS, Mail, MailKind, MailView, SessionStatus, TaskState, clip_line,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Who calls the local API.
#[derive(Clone)]
pub(crate) enum Caller {
    /// The machine owner (the interface, the people commands).
    Owner,
    /// A session (an agent command or a hook).
    Session(Arc<Session>),
}

impl Caller {
    pub fn session(&self) -> Option<&Arc<Session>> {
        match self {
            Caller::Owner => None,
            Caller::Session(s) => Some(s),
        }
    }
}

/// Where a mail goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dest {
    /// A session of this machine.
    Session(SessionId),
    /// The owner of this machine (`@name` of this machine's account): an inbox item.
    Person,
    /// Other machines (the outbox).
    Remote(Vec<MachineId>),
}

/// The default and the longest `check --wait`.
const DEFAULT_WAIT_SECS: u64 = 300;
const MAX_WAIT_SECS: u64 = 3600;

/// Held mail and tasks one member may have waiting on a machine at once, and their bytes.
pub(crate) const MAX_HELD_ITEMS: usize = 16;
pub(crate) const MAX_HELD_BYTES: usize = 1024 * 1024;

/// The fixed bodies of the notices a machine sends back about a mail another machine sent it (the
/// receiver writes the text itself; nothing of the notice's sender is shown).
pub(crate) const NOTICE_NOT_ALLOWED: &str = "not_allowed";
pub(crate) const NOTICE_AGENT_EXITED: &str = "agent_exited";
/// The agent read the question and ended its turn without a reply (it may be asking its person).
pub(crate) const NOTICE_NOT_ANSWERED_YET: &str = "not_answered_yet";
/// The agent read the question and exited without a reply.
pub(crate) const NOTICE_EXITED_UNANSWERED: &str = "agent_exited_unanswered";
/// The owner allowed a held mail: it is delivered. Not shown to the agent; the sender's machine only
/// stops saying that the mail waits.
pub(crate) const NOTICE_ALLOWED: &str = "allowed";

/// True for the bodies a machine may send as a notice about mail it received (section 8).
pub(crate) fn is_notice(body: &str) -> bool {
    [
        NOTICE_NOT_ALLOWED,
        NOTICE_AGENT_EXITED,
        NOTICE_NOT_ANSWERED_YET,
        NOTICE_EXITED_UNANSWERED,
        NOTICE_ALLOWED,
    ]
    .contains(&body)
}

pub(crate) fn re_subject(s: &str) -> String {
    if s.is_empty() || s.to_ascii_lowercase().starts_with("re:") {
        clip_line(s, MAX_LINE_CHARS)
    } else {
        clip_line(&format!("Re: {s}"), MAX_LINE_CHARS)
    }
}

/// Text from a person or an agent of this machine: `\r\n` becomes `\n`.
pub(crate) fn normalize(s: String) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n")
    } else {
        s
    }
}

/// The text smurg writes for a notice about a mail (`what` is a `NOTICE_*`).
pub(crate) fn notice_text(what: &str, orig: &Mail, machine: &str) -> (String, String) {
    let subject = if orig.subject.is_empty() {
        format!("{:?} mail {}", orig.kind, orig.id).to_lowercase()
    } else {
        orig.subject.clone()
    };
    if what == NOTICE_AGENT_EXITED {
        (
            clip_line(&format!("Not answered: {subject}"), MAX_LINE_CHARS),
            format!(
                "The agent {} on {machine} exited before it read your question {} (\"{subject}\"). Nobody will answer it there. Ask another agent, start a task, or tell your user.",
                orig.to, orig.id
            ),
        )
    } else if what == NOTICE_NOT_ANSWERED_YET {
        (
            clip_line(&format!("Not answered yet: {subject}"), MAX_LINE_CHARS),
            format!(
                "The agent {} on {machine} read your question {} (\"{subject}\") and ended its turn without a reply. It may be asking its person first, and that person was told in their inbox. smurg wakes you when a reply comes: do not wait in a loop and do not send the question again. Tell your user that the answer waits on {machine}.",
                orig.to, orig.id
            ),
        )
    } else if what == NOTICE_EXITED_UNANSWERED {
        (
            clip_line(&format!("Not answered: {subject}"), MAX_LINE_CHARS),
            format!(
                "The agent {} on {machine} read your question {} (\"{subject}\") and exited without a reply. Nobody will answer it there. Ask another agent, start a task, or tell your user.",
                orig.to, orig.id
            ),
        )
    } else {
        (
            clip_line(&format!("Not allowed: {subject}"), MAX_LINE_CHARS),
            format!(
                "The owner of {machine} did not allow this message: your mail {} to {} (\"{subject}\") was not delivered and will not be. Do not send it again; tell your user if it matters.",
                orig.id, orig.to
            ),
        )
    }
}

impl Daemon {
    /// The workspace an op acts on: a session's own; for the owner the one named, or the only one. A
    /// damaged workspace is refused with what is wrong with it.
    pub(crate) fn resolve_ws(&self, caller: &Caller, param: Option<WorkspaceId>) -> ApiResult<WorkspaceId> {
        if let Some(s) = caller.session() {
            if let Some(p) = param
                && p != s.workspace
            {
                return Err(ApiError::forbidden("a session acts only in its own workspace"));
            }
            return Ok(s.workspace);
        }
        if let Some(p) = param
            && let Some(e) = self.damaged_error(&p)
        {
            return Err(e);
        }
        let st = self.state();
        match param {
            Some(p) if st.workspaces.contains_key(&p) => Ok(p),
            Some(p) => Err(ApiError::new(ErrorCode::NoWorkspace, format!("no workspace {p}"))),
            None => {
                let mut it = st.workspaces.keys();
                match (it.next(), it.next()) {
                    (Some(w), None) if st.damaged.is_empty() => Ok(*w),
                    (None, _) if !st.damaged.is_empty() => {
                        let id = st.damaged.keys().next().copied();
                        drop(st);
                        Err(id
                            .and_then(|id| self.damaged_error(&id))
                            .unwrap_or_else(|| ApiError::new(ErrorCode::NoWorkspace, "damaged")))
                    }
                    (None, _) => Err(ApiError::new(
                        ErrorCode::NoWorkspace,
                        "there is no workspace yet: run `smurg workspace create <folder>`",
                    )),
                    _ => Err(ApiError::new(
                        ErrorCode::NoWorkspace,
                        "there are several workspaces: name one with --workspace",
                    )),
                }
            }
        }
    }

    /// The address a caller sends from.
    pub(crate) fn caller_address(&self, ws: &Ws, caller: &Caller) -> Address {
        match caller {
            Caller::Session(s) => self.agent_address(ws, &s.name()),
            Caller::Owner => {
                let user = ws.my_user(&self.machine_id).unwrap_or_else(crate::local_user);
                Address::Person(ws.member_name(&user))
            }
        }
    }

    /// The scope of request-derived ids: the session id, or the machine id for the owner.
    pub(crate) fn caller_scope(&self, caller: &Caller) -> String {
        match caller {
            Caller::Session(s) => s.id.to_string(),
            Caller::Owner => self.machine_id.to_string(),
        }
    }

    /// Resolves a mail address.
    pub(crate) fn route(&self, ws: &Ws, to: &Address) -> ApiResult<Dest> {
        match to {
            Address::Agent { machine, session } => {
                if machine == &self.name_in(ws) {
                    Daemon::find_by_name(ws, session)
                        .map(Dest::Session)
                        .ok_or_else(|| {
                            ApiError::not_found(format!("no agent named {session:?} on {machine}"))
                        })
                } else {
                    match ws.roster.machine_by_name(machine) {
                        Some(m) => Ok(Dest::Remote(vec![m.machine_id])),
                        None => Err(ApiError::not_found(format!(
                            "no machine named {machine:?} in this workspace"
                        ))),
                    }
                }
            }
            Address::Session(id) => {
                if ws.sessions.iter().any(|r| &r.info.id == id) {
                    Ok(Dest::Session(*id))
                } else {
                    Err(ApiError::not_found(format!("no session {id} on this machine")))
                }
            }
            Address::Person(name) => {
                let mut members = ws.roster.members_named(name);
                let m = members
                    .next()
                    .ok_or_else(|| ApiError::not_found(format!("no member named {name:?}")))?;
                if members.next().is_some() {
                    return Err(ApiError::bad(format!(
                        "two members are named {name:?}; address one of their agents instead"
                    )));
                }
                if Some(&m.user_id) == ws.my_user(&self.machine_id).as_ref() {
                    return Ok(Dest::Person);
                }
                // A browser keeps no mail: it would wait there for nobody.
                let machines: Vec<MachineId> = ws
                    .roster
                    .machines_of(&m.user_id)
                    .filter(|m| !m.is_browser())
                    .map(|m| m.machine_id)
                    .collect();
                if machines.is_empty() {
                    return Err(ApiError::not_found(format!(
                        "{name} has no computer in this workspace that takes mail (a browser does not)"
                    )));
                }
                Ok(Dest::Remote(machines))
            }
            Address::Machine(_) | Address::MachineId(_) => Err(ApiError::new(
                ErrorCode::InvalidAddress,
                "a machine address is for tasks only; send mail to an agent (<machine>/<session>) or a person (@name)",
            )),
        }
    }

    /// The grant decision for incoming mail or a task from `from_user` (section 3 rule 2). This
    /// machine's own account is the machine itself: always delivered. A sender who is not a member is
    /// refused (fail closed).
    pub(crate) fn grant_for(
        &self,
        ws: &Ws,
        from_user: &smurg_proto::ids::UserId,
    ) -> ApiResult<Option<Grant>> {
        if Some(from_user) == ws.my_user(&self.machine_id).as_ref() {
            return Ok(None);
        }
        if ws.roster.member(from_user).is_none() {
            return Err(ApiError::forbidden(
                "the sender is not a member of this workspace",
            ));
        }
        Ok(Some(self.grant_of(ws, from_user)))
    }

    /// Refuses a new held item from `user` beyond the per-member caps ([`MAX_HELD_ITEMS`],
    /// [`MAX_HELD_BYTES`]): a permanent `too_large`, so the sender's outbox tells its agent.
    pub(crate) fn check_held_cap(
        &self,
        w: &Ws,
        user: &smurg_proto::ids::UserId,
        bytes: usize,
    ) -> ApiResult<()> {
        let (n, b) = w.held_from(user);
        if n >= MAX_HELD_ITEMS || b + bytes > MAX_HELD_BYTES {
            return Err(ApiError::too_large(format!(
                "the owner of {} has not answered your earlier held messages and tasks yet ({n} waiting, at most {MAX_HELD_ITEMS} and 1 MiB): this one was refused, wait until they answer",
                self.name_in(w)
            )));
        }
        Ok(())
    }

    /// Mail that arrives for this machine from an agent or person of this machine or (tests) any
    /// member. The peer layer uses [`Daemon::incoming_mail_from`]. Idempotent by (sender machine, id).
    /// Returns whether the mail is held.
    pub fn incoming_mail(&self, ws: &WorkspaceId, mail: Mail) -> ApiResult<bool> {
        self.incoming_mail_from(ws, mail, false, None)
    }

    /// [`Daemon::incoming_mail`] from machine `from` (`None`: this machine); `solicited` mail is
    /// delivered without asking. Mail to an agent that has exited is refused (`conflict`, permanent):
    /// nobody would read it.
    pub(crate) fn incoming_mail_from(
        &self,
        ws: &WorkspaceId,
        mut mail: Mail,
        solicited: bool,
        from: Option<MachineId>,
    ) -> ApiResult<bool> {
        if &mail.workspace != ws {
            return Err(ApiError::bad("the mail is for another workspace"));
        }
        mail.check_limits()?;
        let notify = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            // `for_member` is taken only from this machine's own account: another account's mail is
            // that member's text anyway.
            if mail.for_member
                && w.my_user(&self.machine_id).unwrap_or_else(crate::local_user) != mail.from_user
            {
                mail.for_member = false;
            }
            let key = MailKey { id: mail.id, from };
            if let Some(r) = w.mail_get(&key) {
                return Ok(r.held);
            }
            if let (Some(m), Some(r)) = (from, mail.reply_to) {
                self.outbox_not_held(w, &r, &m);
            }
            let dest = self.route(w, &mail.to)?;
            if matches!(dest, Dest::Remote(_)) {
                return Err(ApiError::not_found("the recipient is not on this machine"));
            }
            if let Dest::Session(t) = &dest
                && session_exited(w, t)
                && !matches!(mail.kind, MailKind::Result | MailKind::Escalation)
            {
                return Err(ApiError::conflict(format!(
                    "the agent {} has exited: nobody would read this mail",
                    mail.to
                )));
            }
            let (held, notify) = self.accept(w, mail, &dest, None, solicited, from)?;
            if held {
                return Ok(true);
            }
            notify
        };
        if let Some(sid) = notify {
            self.mail_arrived(&sid);
        }
        Ok(false)
    }

    /// Stores a mail for a local destination after the grant decision. Returns (held, session to
    /// wake).
    pub(crate) fn accept(
        &self,
        w: &mut Ws,
        mail: Mail,
        dest: &Dest,
        sender: Option<SessionId>,
        solicited: bool,
        from_machine: Option<MachineId>,
    ) -> ApiResult<(bool, Option<SessionId>)> {
        let grant = self.grant_for(w, &mail.from_user)?;
        let held = !solicited && grant.is_some_and(|g| g.mail_delivery() == Delivery::Hold);
        if held {
            self.check_held_cap(w, &mail.from_user, mail.body.len() + mail.subject.len())?;
        }
        Ok(self.store_mail(w, mail, dest, sender, held, from_machine))
    }

    /// Stores an accepted mail in its mailbox (or the inbox) and announces it; returns whether it is
    /// held and the session to wake.
    fn store_mail(
        &self,
        w: &mut Ws,
        mail: Mail,
        dest: &Dest,
        sender: Option<SessionId>,
        held: bool,
        from_machine: Option<MachineId>,
    ) -> (bool, Option<SessionId>) {
        let mailbox = match dest {
            Dest::Session(s) => Some(*s),
            _ => None,
        };
        let key = MailKey {
            id: mail.id,
            from: from_machine,
        };
        let mut inbox_item = None;
        if held {
            inbox_item = Some(StoredKind::HeldMail { mail: key });
        } else if *dest == Dest::Person {
            inbox_item = Some(StoredKind::PersonMail { mail: key });
        } else if let Some(s) = mailbox
            && matches!(mail.kind, MailKind::Result | MailKind::Escalation)
            && session_exited(w, &s)
        {
            inbox_item = Some(StoredKind::OrphanResult { mail: key });
        }
        let orphan = matches!(inbox_item, Some(StoredKind::OrphanResult { .. }));
        let rec = MailRec {
            seq: w.next_seq(),
            at: util::now_ms(),
            from_machine,
            mailbox,
            sender,
            read: orphan,
            held,
            unanswered: false,
            unanswered_told: false,
            outbox: None,
            mail,
        };
        let view = w.mail_view(&rec, &self.machine_id());
        w.mail.push(rec);
        self.save_mail(w, &key);
        if let Some(item) = inbox_item {
            w.push_item(item);
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
        }
        self.publish(Event::Mail(MailEvent {
            workspace: w.meta.id,
            session: mailbox,
            mail: view,
        }));
        (held, if held || orphan { None } else { mailbox })
    }

    /// Wakes a `check --wait` and the wake engine for a session's new mail.
    pub(crate) fn mail_arrived(&self, sid: &SessionId) {
        if let Some(s) = self.session(sid) {
            s.mail_notify.notify_waiters();
        }
        self.poke_wake();
    }

    /// Sends a mail this machine made (an agent's, the owner's, or a note smurg writes) to its
    /// destination.
    pub(crate) fn send_mail(
        &self,
        ws: &WorkspaceId,
        mail: Mail,
        sender: Option<SessionId>,
    ) -> ApiResult<MailSendResult> {
        mail.check_limits()?;
        let (notify, to) = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if let Some(r) = w.mail_get(&MailKey {
                id: mail.id,
                from: None,
            }) {
                return Ok(MailSendResult {
                    mail: r.mail.clone(),
                    queued: r.outbox.as_ref().is_some_and(|o| o.acked.is_empty()),
                    cannot_wake: false,
                });
            }
            let dest = self.route(w, &mail.to)?;
            if let Dest::Session(t) = &dest {
                if Some(*t) == sender {
                    return Err(ApiError::bad("you cannot send mail to yourself"));
                }
                if session_exited(w, t) && !matches!(mail.kind, MailKind::Result | MailKind::Escalation) {
                    return Err(ApiError::conflict(format!("the agent {} has exited", mail.to)));
                }
            }
            if let Dest::Remote(machines) = dest {
                let key = MailKey {
                    id: mail.id,
                    from: None,
                };
                let rec = MailRec {
                    seq: w.next_seq(),
                    at: util::now_ms(),
                    from_machine: None,
                    mailbox: None,
                    sender,
                    read: false,
                    held: false,
                    unanswered: false,
                    unanswered_told: false,
                    outbox: Some(Outbox {
                        machines: machines.clone(),
                        acked: Vec::new(),
                        refused: Vec::new(),
                        held: Vec::new(),
                    }),
                    mail: mail.clone(),
                };
                let view = w.mail_view(&rec, &self.machine_id());
                w.mail.push(rec);
                self.save_mail(w, &key);
                self.publish(Event::Mail(MailEvent {
                    workspace: *ws,
                    session: sender,
                    mail: view,
                }));
                drop(st);
                let queued = !machines.iter().any(|m| self.peer_handle(ws, m).is_some());
                self.poke_outbox(ws);
                return Ok(MailSendResult {
                    mail,
                    queued,
                    cannot_wake: false,
                });
            }
            let (_, notify) = self.accept(w, mail.clone(), &dest, sender, false, None)?;
            let to = match dest {
                Dest::Session(t) => Some(t),
                _ => None,
            };
            (notify, to)
        };
        if let Some(sid) = notify {
            self.mail_arrived(&sid);
        }
        Ok(MailSendResult {
            mail,
            queued: false,
            cannot_wake: to.is_some_and(|t| self.cannot_wake(&t)),
        })
    }

    /// Delivers a note smurg writes for a task's requester on this machine (a result or an escalation,
    /// possibly in the name of another member's account): solicited, so a grant that asks never holds
    /// it. Idempotent by id.
    pub(crate) fn deliver_note(&self, ws: &WorkspaceId, mail: Mail) -> ApiResult<()> {
        mail.check_limits()?;
        let notify = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if w.mail_get(&MailKey {
                id: mail.id,
                from: None,
            })
            .is_some()
            {
                return Ok(());
            }
            let dest = self.route(w, &mail.to)?;
            if matches!(dest, Dest::Remote(_)) {
                return Err(ApiError::not_found("the requester is not on this machine"));
            }
            // This machine writes the note itself, about a task its own requester gave: it is
            // delivered whatever the membership of the worker's account by now (one that left
            // after the update came must not drop the result).
            let (_, notify) = self.store_mail(w, mail, &dest, None, false, None);
            notify
        };
        if let Some(sid) = notify {
            self.mail_arrived(&sid);
        }
        Ok(())
    }

    /// `mail.send`.
    pub(crate) fn mail_send(
        &self,
        caller: &Caller,
        rid: &RequestId,
        p: MailSendParams,
    ) -> ApiResult<MailSendResult> {
        let ws = self.resolve_ws(caller, p.workspace)?;
        if !matches!(p.kind, MailKind::Status | MailKind::Question) {
            return Err(ApiError::bad(
                "--kind is status or question; smurg sets the other kinds",
            ));
        }
        let body = normalize(p.body);
        if body.trim().is_empty() {
            return Err(ApiError::bad("the body is empty"));
        }
        let id = MailId::derive(&self.caller_scope(caller), &rid.to_string());
        let (from, from_user) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if let Some(task) = &p.task {
                let t = w
                    .task_get(task)
                    .ok_or_else(|| ApiError::not_found(format!("no task {task}")))?;
                if let Some(s) = caller.session()
                    && !self.gave_task(w, t, s)
                    && t.worker != Some(s.id)
                {
                    return Err(ApiError::forbidden(format!(
                        "--task names a task you neither gave nor work on ({task})"
                    )));
                }
            }
            (
                self.caller_address(w, caller),
                w.my_user(&self.machine_id).unwrap_or_else(crate::local_user),
            )
        };
        let mail = Mail {
            id,
            workspace: ws,
            from,
            from_user,
            to: p.to,
            kind: p.kind,
            subject: p.subject,
            body,
            reply_to: None,
            thread: None,
            task: p.task,
            created_at: util::now_ms(),
            for_member: caller.session().is_some_and(|s| s.standing() == Standing::Member),
        };
        self.send_mail(&ws, mail, caller.session().map(|s| s.id))
    }

    /// `mail.reply`.
    pub(crate) fn mail_reply(
        &self,
        caller: &Caller,
        rid: &RequestId,
        p: MailReplyParams,
    ) -> ApiResult<MailSendResult> {
        let body = normalize(p.body);
        if body.trim().is_empty() {
            return Err(ApiError::bad("the body is empty"));
        }
        let id = MailId::derive(&self.caller_scope(caller), &rid.to_string());
        let (ws, mail) = {
            let mut st = self.state();
            let mut found = None;
            for (wid, w) in st.workspaces.iter_mut() {
                if let Some(s) = caller.session()
                    && s.workspace != *wid
                {
                    continue;
                }
                let me_addr = self.caller_address(w, caller);
                let me_user = w.my_user(&self.machine_id).unwrap_or_else(crate::local_user);
                let mine = |r: &MailRec| {
                    r.mail.id == p.id
                        && r.outbox.is_none()
                        && !r.held
                        && match caller.session() {
                            Some(s) => r.mailbox == Some(s.id),
                            None => r.mailbox.is_none(),
                        }
                };
                let Some(idx) = w.mail.iter().position(mine) else {
                    continue;
                };
                // A task smurg gave to this agent is finished with `task done`, not answered.
                if w.mail[idx].mail.kind == MailKind::Task {
                    let t = w.mail[idx]
                        .mail
                        .task
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "t_…".into());
                    return Err(ApiError::bad(format!(
                        "this mail is task {t}: finish it with smurg task done --id {t} (to ask the requester: smurg send --kind question --task {t})"
                    )));
                }
                w.mail[idx].read = true;
                w.mail[idx].unanswered = false;
                let key = w.mail[idx].key();
                let o = w.mail[idx].mail.clone();
                if caller.session().is_some() {
                    // The agent answered: nobody waits for its person any more.
                    let before = w.inbox.len();
                    w.inbox.retain(
                        |i| !matches!(&i.item, StoredKind::UnansweredQuestion { mail, .. } if *mail == key),
                    );
                    if w.inbox.len() != before {
                        self.save(w, Save::Inbox);
                        self.publish_inbox(w);
                    }
                }
                if caller.session().is_none() {
                    // The owner answers mail addressed to them: its inbox item is done.
                    let before = w.inbox.len();
                    w.inbox
                        .retain(|i| !matches!(&i.item, StoredKind::PersonMail { mail } if *mail == key));
                    if w.inbox.len() != before {
                        self.save(w, Save::Inbox);
                        self.publish_inbox(w);
                    }
                }
                found = Some((
                    *wid,
                    Mail {
                        id,
                        workspace: *wid,
                        from: me_addr,
                        from_user: me_user,
                        to: o.from.clone(),
                        kind: MailKind::Reply,
                        subject: re_subject(&o.subject),
                        body: body.clone(),
                        reply_to: Some(o.id),
                        thread: Some(o.thread.unwrap_or(o.id)),
                        task: o.task,
                        created_at: util::now_ms(),
                        for_member: caller.session().is_some_and(|s| s.standing() == Standing::Member),
                    },
                ));
                self.save_mail(w, &key);
                break;
            }
            found.ok_or_else(|| ApiError::not_found(format!("no mail {} for you", p.id)))?
        };
        self.send_mail(&ws, mail, caller.session().map(|s| s.id))
    }

    /// Takes (or peeks at) a session's unread mail.
    fn take_unread(&self, s: &Session, peek: bool) -> Vec<MailView> {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(&s.workspace) else {
            return Vec::new();
        };
        let keys: Vec<MailKey> = w.unread(&s.id).iter().map(|m| m.key()).collect();
        if keys.is_empty() {
            return Vec::new();
        }
        let mut views = Vec::new();
        for k in &keys {
            if let Some(r) = w.mail_key_mut(k) {
                if !peek {
                    r.read_by_agent();
                }
                let r = r.clone();
                views.push(w.mail_view(&r, &self.machine_id()));
            }
        }
        if !peek {
            for k in &keys {
                self.save_mail(w, k);
            }
            let mut m = lock(&s.meta);
            for k in &keys {
                m.woken_for.remove(&k.id);
            }
        }
        views
    }

    /// `mail.check`. `closed` turns true when the caller's connection ends: a wait then stops without
    /// taking mail, so no mail is marked read for a caller that is gone.
    pub(crate) async fn mail_check(
        &self,
        caller: &Caller,
        p: MailCheckParams,
        mut closed: watch::Receiver<bool>,
    ) -> ApiResult<MailCheckResult> {
        let s = match (caller, p.session) {
            (Caller::Session(s), None) => s.clone(),
            (Caller::Session(s), Some(id)) if id == s.id => s.clone(),
            (Caller::Session(_), Some(_)) => {
                return Err(ApiError::forbidden("an agent reads only its own mail"));
            }
            (Caller::Owner, Some(id)) => self
                .session(&id)
                .ok_or_else(|| ApiError::not_found("no such session on this machine"))?,
            (Caller::Owner, None) => return Err(ApiError::bad("name the session whose mail to read")),
        };
        // Without `ack` the mail is returned as by `peek`, and `mail.ack` marks it read later.
        let peek = p.peek || !p.ack;
        let first = self.take_unread(&s, peek);
        if !first.is_empty() || !p.wait {
            return Ok(MailCheckResult {
                messages: first,
                timed_out: false,
            });
        }
        let secs = p
            .timeout_secs
            .unwrap_or(DEFAULT_WAIT_SECS)
            .clamp(1, MAX_WAIT_SECS);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        let _guard = WaiterGuard::new(&s);
        loop {
            let notified = s.mail_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *closed.borrow() {
                return Err(ApiError::new(ErrorCode::Timeout, "the caller went away"));
            }
            let got = self.take_unread(&s, peek);
            if !got.is_empty() {
                return Ok(MailCheckResult {
                    messages: got,
                    timed_out: false,
                });
            }
            if s.pty.has_exited() {
                return Ok(MailCheckResult {
                    messages: Vec::new(),
                    timed_out: false,
                });
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep_until(deadline) => {
                    return Ok(MailCheckResult { messages: Vec::new(), timed_out: true });
                }
                r = closed.changed() => {
                    if r.is_err() || *closed.borrow() {
                        return Err(ApiError::new(ErrorCode::Timeout, "the caller went away"));
                    }
                }
            }
        }
    }

    /// `mail.ack`: marks mail of a session's mailbox read (after a `mail.check` with `ack: false`).
    pub(crate) fn mail_ack(&self, caller: &Caller, p: smurg_proto::local::MailAckParams) -> ApiResult<()> {
        let s = match (caller, p.session) {
            (Caller::Session(s), None) => s.clone(),
            (Caller::Session(s), Some(id)) if id == s.id => s.clone(),
            (Caller::Session(_), Some(_)) => {
                return Err(ApiError::forbidden("an agent reads only its own mail"));
            }
            (Caller::Owner, Some(id)) => self
                .session(&id)
                .ok_or_else(|| ApiError::not_found("no such session on this machine"))?,
            (Caller::Owner, None) => return Err(ApiError::bad("name the session whose mail to mark")),
        };
        if p.ids.len() > 10_000 {
            return Err(ApiError::too_large("too many ids"));
        }
        let mut st = self.state();
        let w = st
            .workspaces
            .get_mut(&s.workspace)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let keys: Vec<MailKey> = w
            .mail
            .iter()
            .filter(|r| r.mailbox == Some(s.id) && !r.read && !r.held && p.ids.contains(&r.mail.id))
            .map(|r| r.key())
            .collect();
        for k in &keys {
            if let Some(r) = w.mail_key_mut(k) {
                r.read_by_agent();
            }
            self.save_mail(w, k);
        }
        let mut m = lock(&s.meta);
        for k in &keys {
            m.woken_for.remove(&k.id);
        }
        Ok(())
    }

    /// The mail waiting in a workspace's outbox, with the machines that have not acknowledged it yet
    /// (the peer step sends these when a channel is up and resends until acknowledged).
    pub fn outbox(&self, ws: &WorkspaceId) -> Vec<(Mail, Vec<MachineId>)> {
        let st = self.state();
        let Some(w) = st.workspaces.get(ws) else {
            return Vec::new();
        };
        w.mail
            .iter()
            .filter_map(|r| {
                let o = r.outbox.as_ref()?;
                let left: Vec<MachineId> = o
                    .machines
                    .iter()
                    .filter(|m| !o.acked.contains(m) && !o.refused.contains(m))
                    .copied()
                    .collect();
                (!left.is_empty()).then(|| (r.mail.clone(), left))
            })
            .collect()
    }

    /// Records that `machine` acknowledged an outbox mail (`PeerRes::MailAccepted`); `held` when the
    /// mail waits there for its owner's allow.
    pub fn outbox_acked(&self, ws: &WorkspaceId, id: &MailId, machine: MachineId, held: bool) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(ws) else {
            return;
        };
        let changed = match w.mail_mut(id).and_then(|r| r.outbox.as_mut()) {
            Some(o) if o.machines.contains(&machine) && !o.acked.contains(&machine) => {
                o.acked.push(machine);
                if held {
                    o.held.push(machine);
                }
                true
            }
            _ => false,
        };
        if changed {
            self.save_mail(w, &MailKey { id: *id, from: None });
            if held {
                self.publish_sent(w, id);
            }
        }
    }

    /// `machine` no longer holds outbox mail `id` in its owner's inbox (the owner answered, or a
    /// reply to it came).
    pub(crate) fn outbox_not_held(&self, w: &mut Ws, id: &MailId, machine: &MachineId) {
        let changed = match w.mail_mut(id).and_then(|r| r.outbox.as_mut()) {
            Some(o) if o.held.contains(machine) => {
                o.held.retain(|m| m != machine);
                true
            }
            _ => false,
        };
        if changed {
            self.save_mail(w, &MailKey { id: *id, from: None });
            self.publish_sent(w, id);
        }
    }

    /// Tells the interface that a mail this machine sent changed (its `held`).
    fn publish_sent(&self, w: &Ws, id: &MailId) {
        if let Some(r) = w.mail_get(&MailKey { id: *id, from: None }) {
            self.publish(Event::Mail(MailEvent {
                workspace: w.meta.id,
                session: r.sender,
                mail: w.mail_view(r, &self.machine_id()),
            }));
        }
    }

    /// A `Stop` without unread mail: the questions this agent has read and not answered. The first
    /// time for each, the owner gets an inbox item (the agent may be asking them in its terminal)
    /// and the sender is told that no reply came yet.
    pub(crate) fn turn_ended(&self, s: &Session) {
        let told: Vec<MailRec> = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(&s.workspace) else {
                return;
            };
            let keys: Vec<MailKey> = w
                .mail
                .iter()
                .filter(|r| r.mailbox == Some(s.id) && r.unanswered && !r.unanswered_told && !r.held)
                .map(|r| r.key())
                .collect();
            let mut told = Vec::new();
            for k in &keys {
                if let Some(r) = w.mail_key_mut(k) {
                    r.unanswered_told = true;
                    told.push(r.clone());
                }
                self.save_mail(w, k);
                w.push_item(StoredKind::UnansweredQuestion {
                    session: s.id,
                    mail: *k,
                });
            }
            if !keys.is_empty() {
                self.save(w, Save::Inbox);
                self.publish_inbox(w);
            }
            told
        };
        for r in told {
            self.notify_sender(&s.workspace, &r, NOTICE_NOT_ANSWERED_YET);
        }
    }

    /// `mail.list`: one session's mail (received and sent), or all.
    pub(crate) fn mail_list(&self, caller: &Caller, p: MailListParams) -> ApiResult<MailListResult> {
        let ws = self.resolve_ws(caller, p.workspace)?;
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let mut recs: Vec<&MailRec> = w
            .mail
            .iter()
            .filter(|r| match &p.session {
                Some(s) => r.mailbox.as_ref() == Some(s) || r.sender.as_ref() == Some(s),
                None => true,
            })
            .collect();
        recs.sort_by_key(|r| r.seq);
        Ok(MailListResult {
            messages: recs
                .into_iter()
                .map(|r| w.mail_view(r, &self.machine_id()))
                .collect(),
        })
    }

    // --- mail whose reader is gone -----------------------------------------------------------------

    /// A session of this machine is gone (it exited, or the daemon restarted under it): its unread
    /// mail becomes inbox items for the owner (a task given to it as mail does not), the sender of each
    /// unread question is told, and every task it worked on becomes `lost`.
    pub(crate) async fn session_gone(&self, ws: WorkspaceId, sid: SessionId) {
        let mut unanswered = Vec::new();
        let (questions, tasks) = {
            let mut st = self.state();
            let Some(w) = st.workspaces.get_mut(&ws) else {
                return;
            };
            // Questions the agent had read and not answered: their senders are told too, and the
            // items that said the agent may be asking its person are gone with it.
            let left: Vec<MailKey> = w
                .mail
                .iter()
                .filter(|r| r.mailbox == Some(sid) && r.unanswered && !r.held)
                .map(|r| r.key())
                .collect();
            for k in &left {
                if let Some(r) = w.mail_key_mut(k) {
                    r.unanswered = false;
                    unanswered.push(r.clone());
                }
                self.save_mail(w, k);
            }
            let before = w.inbox.len();
            w.inbox.retain(
                |i| !matches!(&i.item, StoredKind::UnansweredQuestion { session, .. } if *session == sid),
            );
            let dropped = w.inbox.len() != before;
            let keys: Vec<MailKey> = w.unread(&sid).iter().map(|m| m.key()).collect();
            let mut questions = Vec::new();
            let mut items = 0;
            for k in &keys {
                let mut task_mail = false;
                if let Some(r) = w.mail_key_mut(k) {
                    r.read = true;
                    if r.mail.kind == MailKind::Question {
                        questions.push(r.clone());
                    }
                    // A task given to this agent is lost below and its requester is told: no item.
                    task_mail = r.mail.kind == MailKind::Task;
                }
                self.save_mail(w, k);
                if !task_mail {
                    w.push_item(StoredKind::OrphanResult { mail: *k });
                    items += 1;
                }
            }
            if items > 0 || dropped {
                self.save(w, Save::Inbox);
                self.publish_inbox(w);
            }
            // Every task the session works on: the one it was started for and the ones given to it.
            let tasks: Vec<TaskId> = w
                .tasks
                .iter()
                .filter(|t| t.worker == Some(sid) && t.task.state == TaskState::Running)
                .map(|t| t.task.id)
                .collect();
            (questions, tasks)
        };
        for q in questions {
            self.notify_sender(&ws, &q, NOTICE_AGENT_EXITED);
        }
        for q in unanswered {
            self.notify_sender(&ws, &q, NOTICE_EXITED_UNANSWERED);
        }
        for t in tasks {
            self.task_session_exited(ws, t, sid).await;
        }
    }

    /// Tells the sender of `orig` (a mail this machine received) what became of it: an agent of this
    /// machine gets the notice as a local `escalation`; an agent of another machine gets a notice its
    /// own machine turns into the same text.
    pub(crate) fn notify_sender(&self, ws: &WorkspaceId, orig: &MailRec, what: &str) {
        let (me_name, me_user) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(ws) else { return };
            (
                self.name_in(w),
                w.my_user(&self.machine_id).unwrap_or_else(crate::local_user),
            )
        };
        let mail = match (orig.from_machine, orig.sender) {
            (None, _) if what == NOTICE_ALLOWED => return,
            (None, Some(sender)) => {
                let (subject, body) = notice_text(what, &orig.mail, &me_name);
                Mail {
                    id: MailId::derive(&self.machine_id.to_string(), &format!("{what}:{}", orig.mail.id)),
                    workspace: *ws,
                    from: Address::Machine(me_name),
                    from_user: me_user,
                    to: Address::Session(sender),
                    kind: MailKind::Escalation,
                    subject,
                    body,
                    reply_to: Some(orig.mail.id),
                    thread: Some(orig.mail.thread.unwrap_or(orig.mail.id)),
                    task: orig.mail.task,
                    created_at: util::now_ms(),
                    for_member: false,
                }
            }
            (Some(_), _) if orig.mail.from.is_agent() => Mail {
                id: MailId::derive(&self.machine_id.to_string(), &format!("{what}:{}", orig.mail.id)),
                workspace: *ws,
                from: Address::Machine(me_name),
                from_user: me_user,
                to: orig.mail.from.clone(),
                kind: MailKind::Escalation,
                subject: String::new(),
                body: what.to_string(),
                reply_to: Some(orig.mail.id),
                thread: Some(orig.mail.thread.unwrap_or(orig.mail.id)),
                task: orig.mail.task,
                created_at: util::now_ms(),
                for_member: false,
            },
            _ => return,
        };
        if let Err(e) = self.send_mail(ws, mail, None) {
            eprintln!("smurg daemon: cannot tell the sender of {}: {e}", orig.mail.id);
        }
    }

    /// A notice from machine `m` about mail this machine sent it (checked by the peer layer: `kind`
    /// escalation, `from` that machine, `reply_to` our mail to it, body a `NOTICE_*`): the text is
    /// written here and goes to the agent that sent the mail (or to the owner's inbox).
    pub(crate) fn notice_from_peer(&self, ws: &WorkspaceId, m: MachineId, notice: &Mail) -> ApiResult<()> {
        let (orig, machine_name, me_user) = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let orig = notice
                .reply_to
                .and_then(|r| w.mail_get(&MailKey { id: r, from: None }))
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such mail"))?;
            // Whatever the notice says, the owner there has answered: the mail no longer waits.
            self.outbox_not_held(w, &orig.mail.id, &m);
            if notice.body == NOTICE_ALLOWED {
                return Ok(());
            }
            let name = w
                .roster
                .machine(&m)
                .map(|x| x.name.clone())
                .unwrap_or_else(|| m.to_string());
            // The notice is about machine `m`: it is shown with that machine's member, not with this
            // machine's own (a notice "from bo-box" that names another person reads as forged).
            let user = w
                .roster
                .machine(&m)
                .map(|x| x.user_id.clone())
                .or_else(|| w.my_user(&self.machine_id))
                .unwrap_or_else(crate::local_user);
            (orig, name, user)
        };
        let (subject, body) = notice_text(&notice.body, &orig.mail, &machine_name);
        let id = MailId::derive(
            &m.to_string(),
            &format!("notice:{}:{}", notice.body, orig.mail.id),
        );
        match orig.sender {
            Some(s) => {
                let mail = Mail {
                    id,
                    workspace: *ws,
                    from: Address::Machine(machine_name),
                    from_user: me_user,
                    to: Address::Session(s),
                    kind: MailKind::Escalation,
                    subject,
                    body,
                    reply_to: Some(orig.mail.id),
                    thread: Some(orig.mail.thread.unwrap_or(orig.mail.id)),
                    task: orig.mail.task,
                    created_at: util::now_ms(),
                    for_member: false,
                };
                // Written here, about mail this machine sent: delivered whatever that member's grant
                // says (it is not their mail).
                self.incoming_mail_from(ws, mail, true, None).map(|_| ())
            }
            None => {
                self.note_problem(ws, body);
                Ok(())
            }
        }
    }
}

/// True when no record of session `s` says it runs: it has exited, or its record was taken off the
/// list (removed by hand, or a day after it ended).
pub(crate) fn session_exited(w: &Ws, s: &SessionId) -> bool {
    !w.sessions
        .iter()
        .any(|r| &r.info.id == s && r.info.status != SessionStatus::Exited)
}

struct WaiterGuard {
    s: Arc<Session>,
}

impl WaiterGuard {
    fn new(s: &Arc<Session>) -> Self {
        lock(&s.meta).waiters += 1;
        WaiterGuard { s: s.clone() }
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let mut m = lock(&self.s.meta);
        m.waiters = m.waiters.saturating_sub(1);
    }
}
