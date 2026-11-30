//! The inbox (section 10), grants (section 3) and the members view.

use crate::error::{ApiError, ApiResult};
use crate::state::{MailRec, StoredKind};
use crate::{Daemon, Save};
use smurg_proto::ids::{SessionId, UserId, WorkspaceId};
use smurg_proto::local::{
    GrantSetParams, GrantSetResult, InboxAnswerParams, InboxListResult, InboxShowParams, InboxShowResult,
    MachineView, MemberView, MembersResult, RemovedMachineView,
};
use smurg_proto::types::{GrantView, InboxAnswer, MailPolicy};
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
                        let g = w.grants.entry(u).or_default();
                        g.mail = MailPolicy::Allow;
                        self.save(w, Save::Grants);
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
                (StoredKind::HeldTask { .. }, InboxAnswer::Always) => {
                    return Err(ApiError::bad(
                        "always is for held mail; a task from a member without the agent role always asks. \
                         To let this member's tasks run without asking, give them the agent role \
                         (smurg grant <member> --role agent), then allow this one",
                    ));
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
            After::Join(item, allow) => self.answer_join(ws, item, allow)?,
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

    /// `grant.set`.
    pub(crate) fn grant_set(&self, ws: WorkspaceId, p: GrantSetParams) -> ApiResult<GrantSetResult> {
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
        let g = w.grants.entry(user.clone()).or_default();
        if let Some(r) = p.role {
            g.role = r;
        }
        if let Some(m) = p.mail {
            g.mail = m;
        }
        let grant = *g;
        self.save(w, Save::Grants);
        let theirs: Vec<smurg_proto::ids::MachineId> =
            w.roster.machines_of(&user).map(|m| m.machine_id).collect();
        drop(st);
        // Tell the member's machines what they may do here now.
        let ev = smurg_proto::peer::PeerMsg::Ev(smurg_proto::peer::PeerEvent::Grants(GrantView {
            machine: self.machine_id(),
            grant,
            own: false,
        }));
        for h in self.peer_handles(&ws) {
            if theirs.contains(&h.machine) && h.out.try_send(ev.clone()).is_err() {
                h.mark_dirty(crate::peers::Dirty::Grants);
            }
        }
        self.publish_roster(&ws);
        Ok(GrantSetResult { user_id: user, grant })
    }

    fn members_of(&self, w: &crate::state::Ws) -> Vec<MemberView> {
        let me = w.my_user(&self.machine_id);
        let present = self.present(&w.meta.id);
        let grants_for_me: std::collections::HashMap<_, _> = self
            .peer_handles(&w.meta.id)
            .iter()
            .map(|h| (h.machine, *crate::lock(&h.grants_for_me)))
            .collect();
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
                            }
                        })
                        .collect(),
                    grant: (!you).then(|| w.grants.get(&m.user_id).copied().unwrap_or_default()),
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
        })
    }
}
