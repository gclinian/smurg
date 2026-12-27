//! The inbox (section 10), grants (section 3) and the members view.

use crate::error::{ApiError, ApiResult};
use crate::state::{MailRec, StoredKind};
use crate::{Daemon, Save};
use smurg_proto::ids::{SessionId, UserId, WorkspaceId};
use smurg_proto::local::{
    GrantDefaultParams, GrantDefaultResult, GrantSetParams, GrantSetResult, InboxAnswerParams,
    InboxListResult, InboxShowParams, InboxShowResult, MachineView, MemberView, MembersResult,
    RemovedMachineView, SettingsResult, SettingsSetParams,
};
use smurg_proto::types::{Grant, GrantView, InboxAnswer, MailPolicy};
use std::sync::Arc;

enum After {
    Nothing,
    Wake(SessionId),
    RunTask(smurg_proto::ids::TaskId),
    RefuseTask(smurg_proto::ids::TaskId),
    /// Tell the sender of a held mail that it was not allowed.
    Denied(MailRec),
    /// The mail was allowed, but its agent had exited: the sender of a question is told.
    AllowedToExited(MailRec),
    /// A machine join the owner allowed or refused.
    Join(StoredKind, bool),
}

impl Daemon {
    /// `inbox.list`: every item in its preview form.
    pub(crate) fn inbox_list(&self, ws: WorkspaceId) -> ApiResult<InboxListResult> {
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        Ok(InboxListResult {
            items: w.inbox_previews(),
        })
    }

    /// `inbox.show`: one item whole.
    pub(crate) fn inbox_show(&self, ws: WorkspaceId, p: InboxShowParams) -> ApiResult<InboxShowResult> {
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        w.inbox
            .iter()
            .find(|i| i.id == p.item)
            .and_then(|i| w.inbox_view(i))
            .map(|item| InboxShowResult { item })
            .ok_or_else(|| ApiError::not_found(format!("no inbox item {}", p.item)))
    }

    /// `inbox.answer`: allow / always / deny a held mail, a held task or a machine join; dismiss an
    /// informational item.
    pub(crate) async fn inbox_answer(
        self: &Arc<Self>,
        ws: WorkspaceId,
        p: InboxAnswerParams,
    ) -> ApiResult<()> {
        let mut allowed = None;
        // The member whose grant `always` opened: their machines are told afterwards.
        let mut opened = None;
        // Somebody new comes in only when the owner's plan has a place; else the question stays.
        let new = p.answer == InboxAnswer::Allow
            && self.state().workspaces.get(&ws).is_some_and(|w| {
                w.inbox_index(&p.item)
                    .and_then(|i| w.inbox.get(i))
                    .is_some_and(|i| match &i.item {
                        StoredKind::MachineJoin { user_id, .. } => crate::plan::comes_new(w, user_id),
                        _ => false,
                    })
            });
        if new {
            self.ask_place(&ws).await?;
        }
        let after = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let i = w
                .inbox_index(&p.item)
                .ok_or_else(|| ApiError::not_found(format!("no inbox item {}", p.item)))?;
            let item = w.inbox[i].item.clone();
            let after = match (&item, p.answer) {
                (StoredKind::HeldMail { mail: k }, InboxAnswer::Allow | InboxAnswer::Always) => {
                    let mut wake = After::Nothing;
                    let mut from_user = None;
                    let exited = w
                        .mail_get(k)
                        .and_then(|r| r.mailbox)
                        .is_some_and(|s| crate::mail::session_exited(w, &s));
                    if let Some(r) = w.mail_key_mut(k) {
                        r.held = false;
                        from_user = Some(r.mail.from_user.clone());
                        if exited {
                            r.read = true;
                            wake = After::AllowedToExited(r.clone());
                        } else if let Some(s) = r.mailbox {
                            wake = After::Wake(s);
                        }
                        allowed = Some(r.clone());
                    }
                    if p.answer == InboxAnswer::Always
                        && let Some(u) = from_user
                    {
                        self.allow_mail_of(w, &u);
                        opened = Some(u);
                    }
                    self.save_mail(w, k);
                    if exited {
                        w.push_item(StoredKind::OrphanResult { mail: *k });
                    }
                    wake
                }
                (StoredKind::HeldMail { mail: k }, InboxAnswer::Deny) => {
                    let rec = w.mail_get(k).cloned();
                    w.mail.retain(|r| &r.key() != k);
                    self.save_mail(w, k);
                    match rec {
                        Some(r) => After::Denied(r),
                        None => After::Nothing,
                    }
                }
                (StoredKind::HeldTask { task }, InboxAnswer::Allow) => After::RunTask(*task),
                (StoredKind::HeldTask { task }, InboxAnswer::Always) => {
                    // `always` sets `mail: allow` for the requester's member (keeping the role): the mail
                    // setting governs tasks too.
                    if let Some(u) = w.task_get(task).map(|r| r.task.from_user.clone()) {
                        self.allow_mail_of(w, &u);
                        opened = Some(u);
                    }
                    After::RunTask(*task)
                }
                (StoredKind::HeldTask { task }, InboxAnswer::Deny) => After::RefuseTask(*task),
                (StoredKind::MachineJoin { .. }, InboxAnswer::Allow) => After::Join(item.clone(), true),
                (StoredKind::MachineJoin { .. }, InboxAnswer::Deny) => After::Join(item.clone(), false),
                (StoredKind::MachineJoin { .. }, _) => {
                    return Err(ApiError::bad("answer a machine join with allow or deny"));
                }
                (
                    StoredKind::PersonMail { .. }
                    | StoredKind::WaitingSession { .. }
                    | StoredKind::UnansweredQuestion { .. }
                    | StoredKind::OrphanResult { .. }
                    | StoredKind::Problem { .. },
                    InboxAnswer::Dismiss,
                ) => {
                    if let StoredKind::PersonMail { mail: k } = &item
                        && let Some(r) = w.mail_key_mut(k)
                    {
                        r.read = true;
                        self.save_mail(w, k);
                    }
                    if let StoredKind::Problem { message } = &item {
                        w.problems.retain(|x| x != message);
                    }
                    After::Nothing
                }
                (StoredKind::HeldMail { .. } | StoredKind::HeldTask { .. }, InboxAnswer::Dismiss) => {
                    return Err(ApiError::bad("answer a held item with allow, always or deny"));
                }
                (_, _) => return Err(ApiError::bad("this item is only dismissed")),
            };
            if let Some(i) = w.inbox_index(&p.item) {
                w.inbox.remove(i);
            }
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
            after
        };
        if let Some(u) = opened {
            self.tell_grants(&ws, &u);
        }
        if let Some(r) = allowed {
            self.notify_sender(&ws, &r, crate::mail::NOTICE_ALLOWED);
        }
        match after {
            After::Nothing => {}
            After::Wake(s) => self.mail_arrived(&s),
            After::RunTask(t) => {
                {
                    let mut st = self.state();
                    if let Some(w) = st.workspaces.get_mut(&ws)
                        && let Some(rec) = w.task_mut(&t)
                    {
                        rec.task.state = smurg_proto::types::TaskState::Offered;
                        self.save_task(w, &t);
                    }
                }
                self.run_task(ws, t).await?;
            }
            After::RefuseTask(t) => self.refuse_task(ws, t),
            After::Denied(r) => self.notify_sender(&ws, &r, crate::mail::NOTICE_NOT_ALLOWED),
            After::AllowedToExited(r) => {
                if r.mail.kind == smurg_proto::types::MailKind::Question {
                    self.notify_sender(&ws, &r, crate::mail::NOTICE_AGENT_EXITED);
                }
            }
            After::Join(item, allow) => {
                self.answer_join(ws, item, allow)?;
                self.members_now(&ws).await;
            }
        }
        Ok(())
    }

    /// Finds a member by account id or by name.
    fn find_member(&self, ws: &crate::state::Ws, who: &str) -> ApiResult<UserId> {
        if let Ok(u) = UserId::new(who)
            && ws.roster.member(&u).is_some()
        {
            return Ok(u);
        }
        let mut named = ws.roster.members_named(who);
        let m = named
            .next()
            .ok_or_else(|| ApiError::not_found(format!("no member {who:?}")))?;
        if named.next().is_some() {
            return Err(ApiError::bad(format!(
                "two members are named {who:?}; give the account id instead"
            )));
        }
        Ok(m.user_id.clone())
    }

    /// Sets `mail: allow` for a member (`always`), keeping the role; a member without a grant of their
    /// own gets one from their effective grant. The caller then calls [`Daemon::tell_grants`].
    fn allow_mail_of(&self, w: &mut crate::state::Ws, u: &UserId) {
        let cur = self.grant_of(w, u);
        let g = w.grants.entry(u.clone()).or_insert(cur);
        g.mail = MailPolicy::Allow;
        self.save(w, Save::Grants);
    }

    /// Tells a member's machines the grant they have here now (`Grants`), and the interface the new roster
    /// view. Call it without the state lock.
    fn tell_grants(&self, ws: &WorkspaceId, user: &UserId) {
        let (grant, theirs) = {
            let st = self.state();
            let Some(w) = st.workspaces.get(ws) else {
                return;
            };
            let theirs: Vec<smurg_proto::ids::MachineId> =
                w.roster.machines_of(user).map(|m| m.machine_id).collect();
            (self.grant_of(w, user), theirs)
        };
        let ev = smurg_proto::peer::PeerMsg::Ev(smurg_proto::peer::PeerEvent::Grants(GrantView {
            machine: self.machine_id(),
            grant,
            own: false,
            conversations: Some(self.settings().share_conversations),
        }));
        for h in self.peer_handles(ws) {
            if theirs.contains(&h.machine) && h.out.try_send(ev.clone()).is_err() {
                h.mark_dirty(crate::peers::Dirty::Grants);
            }
        }
        self.publish_roster(ws);
    }

    /// `grant.set`: the given fields, the others from the member's effective grant at this moment; or
    /// `reset`, which removes the member's own grant (they follow the machine's default again).
    pub(crate) fn grant_set(&self, ws: WorkspaceId, p: GrantSetParams) -> ApiResult<GrantSetResult> {
        if p.reset && (p.role.is_some() || p.mail.is_some()) {
            return Err(ApiError::bad(
                "reset removes the member's grant: leave out role and mail",
            ));
        }
        let (user, grant) = {
            let mut st = self.state();
            let w = st
                .workspaces
                .get_mut(&ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            let user = self.find_member(w, &p.member)?;
            if Some(&user) == w.my_user(&self.machine_id).as_ref() {
                return Err(ApiError::bad(
                    "that is you: your own machines always have the agent role",
                ));
            }
            if p.reset {
                w.grants.remove(&user);
            } else {
                let cur = self.grant_of(w, &user);
                let g = w.grants.entry(user.clone()).or_insert(cur);
                if let Some(r) = p.role {
                    g.role = r;
                }
                if let Some(m) = p.mail {
                    g.mail = m;
                }
            }
            self.save(w, Save::Grants);
            let grant = self.grant_of(w, &user);
            (user, grant)
        };
        // Tell the member's machines what they may do here now.
        self.tell_grants(&ws, &user);
        Ok(GrantSetResult { user_id: user, grant })
    }

    /// `grant.default`: the machine's default grant for members without a grant of their own, in every
    /// workspace (stored in `config.json`; left out there, [`Grant::MEMBER_DEFAULT`], which is `agent`
    /// since 0.9.3). Every peer is told its grant again.
    pub(crate) fn grant_default(&self, p: GrantDefaultParams) -> ApiResult<GrantDefaultResult> {
        if p.role.is_none() && p.mail.is_none() {
            return Ok(GrantDefaultResult {
                grant: self.settings().grant_default,
            });
        }
        let s = self.write_config(|cfg| {
            let mut g = cfg.grant_default.unwrap_or(Grant::MEMBER_DEFAULT);
            if let Some(r) = p.role {
                g.role = r;
            }
            if let Some(m) = p.mail {
                g.mail = m;
            }
            cfg.grant_default = Some(g);
        })?;
        for ws in self.workspace_ids() {
            for h in self.peer_handles(&ws) {
                h.mark_dirty(crate::peers::Dirty::Grants);
            }
            self.publish_roster(&ws);
        }
        Ok(GrantDefaultResult {
            grant: s.grant_default,
        })
    }

    /// `settings.set`: changes the given settings (in `config.json`) and answers them all.
    pub(crate) fn settings_set(&self, p: SettingsSetParams) -> ApiResult<SettingsResult> {
        if p.default_agent.is_some() && p.default_agent_auto {
            return Err(ApiError::bad(
                "default_agent and default_agent_auto do not go together",
            ));
        }
        let before = self.settings();
        let s = if p.auto_register.is_some()
            || p.approve_messages.is_some()
            || p.share_conversations.is_some()
            || p.own_computers.is_some()
            || p.default_agent.is_some()
            || p.default_agent_auto
        {
            self.write_config(|cfg| {
                if let Some(on) = p.auto_register {
                    cfg.auto_register = Some(on);
                }
                if let Some(on) = p.approve_messages {
                    cfg.approve_messages = Some(on);
                }
                if let Some(on) = p.share_conversations {
                    cfg.share_conversations = Some(on);
                }
                if let Some(policy) = p.own_computers {
                    cfg.own_computers = Some(policy);
                }
                if let Some(agent) = p.default_agent {
                    cfg.default_agent = Some(agent);
                } else if p.default_agent_auto {
                    cfg.default_agent = None;
                }
            })?
        } else {
            before
        };
        if s.own_computers != before.own_computers {
            // Every channel says what its computer may do now, and closes what it may no longer use.
            self.own_changed();
            self.computers_changed();
        }
        if s.share_conversations != before.share_conversations {
            // Every member's machines learn whether they may read the conversations here (their grant
            // view says it); a member's prompt that waits is not handed over while it is off.
            for ws in self.workspace_ids() {
                for h in self.peer_handles(&ws) {
                    h.mark_dirty(crate::peers::Dirty::Grants);
                }
            }
        }
        Ok(SettingsResult {
            default_grant: s.grant_default,
            auto_register: s.auto_register,
            approve_messages: s.approve_messages,
            share_conversations: s.share_conversations,
            own_computers: s.own_computers,
            default_agent: s.default_agent,
        })
    }

    fn members_of(&self, w: &crate::state::Ws) -> Vec<MemberView> {
        let me = w.my_user(&self.machine_id);
        let present = self.present(&w.meta.id);
        let handles = self.peer_handles(&w.meta.id);
        let grants_for_me: std::collections::HashMap<_, _> = handles
            .iter()
            .map(|h| (h.machine, *crate::lock(&h.grants_for_me)))
            .collect();
        let features: std::collections::HashMap<_, _> =
            handles.iter().map(|h| (h.machine, h.features.clone())).collect();
        w.roster
            .members
            .iter()
            .map(|m| {
                let you = Some(&m.user_id) == me.as_ref();
                MemberView {
                    user_id: m.user_id.clone(),
                    name: m.name.clone(),
                    email: m.email.clone(),
                    role: m.role,
                    you,
                    machines: w
                        .roster
                        .machines_of(&m.user_id)
                        .map(|mm| {
                            let this = mm.machine_id == self.machine_id;
                            MachineView {
                                machine_id: mm.machine_id,
                                name: mm.name.clone(),
                                online: this || present.contains_key(&mm.machine_id),
                                this_machine: this,
                                grants_for_you: grants_for_me.get(&mm.machine_id).copied(),
                                features: features.get(&mm.machine_id).cloned().unwrap_or_default(),
                                browser: mm.is_browser(),
                            }
                        })
                        .collect(),
                    grant: (!you).then(|| self.grant_of(w, &m.user_id)),
                    grant_is_default: !you && !w.grants.contains_key(&m.user_id),
                }
            })
            .collect()
    }

    /// `members`.
    pub(crate) fn members(&self, ws: WorkspaceId) -> ApiResult<MembersResult> {
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let mut removed_machines: Vec<RemovedMachineView> = w
            .roster
            .removed_keys
            .iter()
            .map(|k| RemovedMachineView {
                machine_id: k.machine_id,
                name: k.name.clone(),
                user_id: k.user_id.clone(),
                member_name: k.member_name.clone(),
                email: k.email.clone(),
                removed_at: k.removed_at,
            })
            .collect();
        removed_machines.sort_by_key(|k| std::cmp::Reverse(k.removed_at));
        Ok(MembersResult {
            roster_version: w.roster.version,
            members: self.members_of(w),
            removed_machines,
            invites_revoked: None,
            default_grant: self.settings().grant_default,
        })
    }
}
