//! Mail (section 8) on this machine: addresses, the mailbox of each session, ids from request ids,
//! `mail.send|check|reply|list`, the grant decision for incoming mail and held mail, and the outbox for
//! mail to another machine (sent by the peer step).

use crate::error::{ApiError, ApiResult};
use crate::sessions::Session;
use crate::state::{MailRec, Outbox, Ws};
use crate::{Daemon, Save, lock, util};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{InboxItemId, MachineId, MailId, SessionId, WorkspaceId};
use smurg_proto::local::{
    Event, MailCheckParams, MailCheckResult, MailEvent, MailListParams, MailListResult, MailReplyParams,
    MailSendParams, MailSendResult, RequestId,
};
use smurg_proto::types::{
    Address, Delivery, Grant, InboxItem, InboxItemKind, Mail, MailKind, MailView, SessionStatus,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Who calls the local API.
#[derive(Clone)]
pub(crate) enum Caller {
    /// The machine owner (the app, the people commands).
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

pub(crate) fn re_subject(s: &str) -> String {
    if s.is_empty() || s.to_ascii_lowercase().starts_with("re:") {
        s.to_string()
    } else {
        format!("Re: {s}")
    }
}

impl Daemon {
    /// The workspace an op acts on: a session's own; for the owner the one named, or the only one.
    pub(crate) fn resolve_ws(&self, caller: &Caller, param: Option<WorkspaceId>) -> ApiResult<WorkspaceId> {
        if let Some(s) = caller.session() {
            if let Some(p) = param
                && p != s.workspace
            {
                return Err(ApiError::forbidden("a session acts only in its own workspace"));
            }
            return Ok(s.workspace);
        }
        let st = self.state();
        match param {
            Some(p) if st.workspaces.contains_key(&p) => Ok(p),
            Some(p) => Err(ApiError::new(ErrorCode::NoWorkspace, format!("no workspace {p}"))),
            None => {
                let mut it = st.workspaces.keys();
                match (it.next(), it.next()) {
                    (Some(w), None) => Ok(*w),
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
                let machines: Vec<MachineId> =
                    ws.roster.machines_of(&m.user_id).map(|m| m.machine_id).collect();
                if machines.is_empty() {
                    return Err(ApiError::not_found(format!(
                        "{name} has no machine in this workspace"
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
        // A member's own other machines count as `agent` with `mail: allow`: same account as ours,
        // handled above. Everyone else has the grant the owner set (default viewer, ask).
        Ok(Some(ws.grants.get(from_user).copied().unwrap_or_default()))
    }

    /// Mail that arrives for this machine: from a local agent or person, or (in the peer step) from
    /// another machine. The peer layer must first check that `mail.from_user` is the account the
    /// channel's machine belongs to. Idempotent by mail id. Returns whether the mail is held.
    pub fn incoming_mail(&self, ws: &WorkspaceId, mail: Mail) -> ApiResult<bool> {
        self.incoming_mail_from(ws, mail, false)
    }

    /// [`Daemon::incoming_mail`]; `solicited` mail (a reply to mail this machine sent, mail about a task
    /// it gave) is delivered without asking.
    pub(crate) fn incoming_mail_from(
        &self,
        ws: &WorkspaceId,
        mail: Mail,
        solicited: bool,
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
            if let Some(r) = w.mail.iter().find(|r| r.mail.id == mail.id) {
                return Ok(r.held);
            }
            let dest = self.route(w, &mail.to)?;
            if matches!(dest, Dest::Remote(_)) {
                return Err(ApiError::not_found("the recipient is not on this machine"));
            }
            let (held, notify) = self.accept(w, mail, &dest, None, solicited)?;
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
    fn accept(
        &self,
        w: &mut Ws,
        mail: Mail,
        dest: &Dest,
        sender: Option<SessionId>,
        solicited: bool,
    ) -> ApiResult<(bool, Option<SessionId>)> {
        let grant = self.grant_for(w, &mail.from_user)?;
        let held = !solicited && grant.is_some_and(|g| g.mail_delivery() == Delivery::Hold);
        let from_member = w.member_name(&mail.from_user);
        let mailbox = match dest {
            Dest::Session(s) => Some(*s),
            _ => None,
        };
        let mut inbox_item = None;
        if held {
            inbox_item = Some(InboxItemKind::HeldMail {
                mail: mail.clone(),
                from_member,
            });
        } else if *dest == Dest::Person {
            inbox_item = Some(InboxItemKind::PersonMail {
                mail: mail.clone(),
                from_member,
            });
        } else if let Some(s) = mailbox
            && matches!(mail.kind, MailKind::Result | MailKind::Escalation)
            && w.sessions
                .iter()
                .any(|r| r.info.id == s && r.info.status == SessionStatus::Exited)
        {
            inbox_item = Some(InboxItemKind::OrphanResult { mail: mail.clone() });
        }
        let rec = MailRec {
            seq: w.next_seq(),
            mailbox,
            sender,
            read: false,
            held,
            outbox: None,
            mail,
        };
        let view = w.mail_view(&rec);
        w.mail.push(rec);
        self.save(w, Save::Mail);
        if let Some(item) = inbox_item {
            w.inbox.push(InboxItem {
                id: InboxItemId::from_random_bytes(util::random8()?),
                workspace: w.meta.id,
                created_at: util::now_ms(),
                item,
            });
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
        }
        self.publish(Event::Mail(MailEvent {
            workspace: w.meta.id,
            session: mailbox,
            mail: view,
        }));
        Ok((held, if held { None } else { mailbox }))
    }

    /// Wakes a `check --wait` and the wake engine for a session's new mail.
    pub(crate) fn mail_arrived(&self, sid: &SessionId) {
        if let Some(s) = self.session(sid) {
            s.mail_notify.notify_waiters();
        }
        self.poke_wake();
    }

    /// Sends a mail this machine made (an agent's, the owner's, or a task result) to its destination.
    pub(crate) fn send_mail(
        &self,
        ws: &WorkspaceId,
        mail: Mail,
        sender: Option<SessionId>,
    ) -> ApiResult<MailSendResult> {
        mail.check_limits()?;
        let notify = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if let Some(r) = w.mail.iter().find(|r| r.mail.id == mail.id) {
                return Ok(MailSendResult {
                    mail: r.mail.clone(),
                    queued: r.outbox.as_ref().is_some_and(|o| o.acked.is_empty()),
                });
            }
            let dest = self.route(w, &mail.to)?;
            if let Dest::Session(t) = &dest {
                if Some(*t) == sender {
                    return Err(ApiError::bad("you cannot send mail to yourself"));
                }
                let exited = w
                    .sessions
                    .iter()
                    .any(|r| r.info.id == *t && r.info.status == SessionStatus::Exited);
                if exited && !matches!(mail.kind, MailKind::Result | MailKind::Escalation) {
                    return Err(ApiError::conflict(format!("the agent {} has exited", mail.to)));
                }
            }
            if let Dest::Remote(machines) = dest {
                let rec = MailRec {
                    seq: w.next_seq(),
                    mailbox: None,
                    sender,
                    read: false,
                    held: false,
                    outbox: Some(Outbox {
                        machines: machines.clone(),
                        acked: Vec::new(),
                        refused: Vec::new(),
                    }),
                    mail: mail.clone(),
                };
                let view = w.mail_view(&rec);
                w.mail.push(rec);
                self.save(w, Save::Mail);
                self.publish(Event::Mail(MailEvent {
                    workspace: *ws,
                    session: sender,
                    mail: view,
                }));
                drop(st);
                let queued = !machines.iter().any(|m| self.peer_handle(ws, m).is_some());
                self.poke_outbox(ws);
                return Ok(MailSendResult { mail, queued });
            }
            let (_, notify) = self.accept(w, mail.clone(), &dest, sender, false)?;
            notify
        };
        if let Some(sid) = notify {
            self.mail_arrived(&sid);
        }
        Ok(MailSendResult { mail, queued: false })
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
        if p.body.trim().is_empty() {
            return Err(ApiError::bad("the body is empty"));
        }
        let id = MailId::derive(&self.caller_scope(caller), &rid.to_string());
        let (from, from_user) = {
            let st = self.state();
            let w = st
                .workspaces
                .get(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            if let Some(task) = &p.task
                && !w.tasks.iter().any(|t| &t.task.id == task)
            {
                return Err(ApiError::not_found(format!("no task {task}")));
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
            body: p.body,
            reply_to: None,
            thread: None,
            task: p.task,
            created_at: util::now_ms(),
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
        if p.body.trim().is_empty() {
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
                let Some(orig) = w.mail_mut(&p.id) else { continue };
                if orig.outbox.is_some() {
                    continue;
                }
                let mine = match caller.session() {
                    Some(s) => orig.mailbox == Some(s.id),
                    None => orig.mailbox.is_none(),
                };
                if !mine || orig.held {
                    continue;
                }
                orig.read = true;
                let o = orig.mail.clone();
                if caller.session().is_none() {
                    // The owner answers mail addressed to them: its inbox item is done.
                    let before = w.inbox.len();
                    w.inbox.retain(
                        |i| !matches!(&i.item, InboxItemKind::PersonMail { mail, .. } if mail.id == o.id),
                    );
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
                        body: p.body.clone(),
                        reply_to: Some(o.id),
                        thread: Some(o.thread.unwrap_or(o.id)),
                        task: o.task,
                        created_at: util::now_ms(),
                    },
                ));
                self.save(w, Save::Mail);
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
        let ids: Vec<MailId> = w.unread(&s.id).iter().map(|m| m.mail.id).collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let mut views = Vec::new();
        for id in &ids {
            if let Some(r) = w.mail.iter_mut().find(|r| &r.mail.id == id) {
                if !peek {
                    r.read = true;
                }
                let r = r.clone();
                views.push(w.mail_view(&r));
            }
        }
        if !peek {
            self.save(w, Save::Mail);
            let mut m = lock(&s.meta);
            for id in &ids {
                m.woken_for.remove(id);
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
        let first = self.take_unread(&s, p.peek);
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
            let got = self.take_unread(&s, p.peek);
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

    /// Records that `machine` acknowledged an outbox mail (`PeerRes::MailAccepted`).
    pub fn outbox_acked(&self, ws: &WorkspaceId, id: &MailId, machine: MachineId) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(ws) else {
            return;
        };
        let changed = match w.mail_mut(id).and_then(|r| r.outbox.as_mut()) {
            Some(o) if o.machines.contains(&machine) && !o.acked.contains(&machine) => {
                o.acked.push(machine);
                true
            }
            _ => false,
        };
        if changed {
            self.save(w, Save::Mail);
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
            messages: recs.into_iter().map(|r| w.mail_view(r)).collect(),
        })
    }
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
