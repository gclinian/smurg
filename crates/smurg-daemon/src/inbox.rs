//! The inbox (section 10), grants (section 3) and the members view.

use crate::error::{ApiError, ApiResult};
use crate::{Daemon, Save};
use smurg_proto::ids::{SessionId, UserId, WorkspaceId};
use smurg_proto::local::{
    GrantSetParams, GrantSetResult, InboxAnswerParams, InboxListResult, MachineView, MemberView,
    MembersResult,
};
use smurg_proto::types::{GrantView, InboxAnswer, InboxItemKind, MailPolicy};
use std::sync::Arc;

enum After {
    Nothing,
    Wake(SessionId),
    RunTask(smurg_proto::ids::TaskId),
    RefuseTask(smurg_proto::ids::TaskId),
}

impl Daemon {
    /// `inbox.list`.
    pub(crate) fn inbox_list(&self, ws: WorkspaceId) -> ApiResult<InboxListResult> {
        let st = self.state();
        let w = st
            .workspaces
            .get(&ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let mut items = w.inbox.clone();
        items.sort_by_key(|i| i.created_at);
        Ok(InboxListResult { items })
    }

    /// `inbox.answer`: allow / always / deny a held mail or task; dismiss an informational item.
    pub(crate) async fn inbox_answer(
        self: &Arc<Self>,
        ws: WorkspaceId,
        p: InboxAnswerParams,
    ) -> ApiResult<()> {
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
                (InboxItemKind::HeldMail { mail, .. }, InboxAnswer::Allow | InboxAnswer::Always) => {
                    if p.answer == InboxAnswer::Always {
                        let g = w.grants.entry(mail.from_user.clone()).or_default();
                        g.mail = MailPolicy::Allow;
                        self.save(w, Save::Grants);
                    }
                    let mut wake = After::Nothing;
                    if let Some(r) = w.mail_mut(&mail.id) {
                        r.held = false;
                        if let Some(s) = r.mailbox {
                            wake = After::Wake(s);
                        }
                    }
                    self.save(w, Save::Mail);
                    wake
                }
                (InboxItemKind::HeldMail { mail, .. }, InboxAnswer::Deny) => {
                    w.mail.retain(|r| r.mail.id != mail.id);
                    self.save(w, Save::Mail);
                    After::Nothing
                }
                (InboxItemKind::HeldTask { task, .. }, InboxAnswer::Allow) => After::RunTask(task.id),
                (InboxItemKind::HeldTask { .. }, InboxAnswer::Always) => {
                    return Err(ApiError::bad(
                        "always is for held mail; a task from a member without the agent role always asks. \
                         To let this member's tasks run without asking, give them the agent role \
                         (smurg grant <member> --role agent), then allow this one",
                    ));
                }
                (InboxItemKind::HeldTask { task, .. }, InboxAnswer::Deny) => After::RefuseTask(task.id),
                (
                    InboxItemKind::PersonMail { .. }
                    | InboxItemKind::WaitingSession { .. }
                    | InboxItemKind::OrphanResult { .. },
                    InboxAnswer::Dismiss,
                ) => {
                    if let InboxItemKind::PersonMail { mail, .. } = &item
                        && let Some(r) = w.mail_mut(&mail.id)
                    {
                        r.read = true;
                        self.save(w, Save::Mail);
                    }
                    After::Nothing
                }
                (InboxItemKind::HeldMail { .. } | InboxItemKind::HeldTask { .. }, InboxAnswer::Dismiss) => {
                    return Err(ApiError::bad("answer a held item with allow, always or deny"));
                }
                (_, _) => return Err(ApiError::bad("this item is only dismissed")),
            };
            w.inbox.remove(i);
            self.save(w, Save::Inbox);
            self.publish_inbox(w);
            after
        };
        match after {
            After::Nothing => {}
            After::Wake(s) => self.mail_arrived(&s),
            After::RunTask(t) => {
                if let Some(rec) = self.state().workspaces.get_mut(&ws).and_then(|w| w.task_mut(&t)) {
                    rec.task.state = smurg_proto::types::TaskState::Offered;
                }
                self.run_task(ws, t).await?;
            }
            After::RefuseTask(t) => self.refuse_task(ws, t),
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
            if theirs.contains(&h.machine) {
                let _ = h.out.try_send(ev.clone());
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
        Ok(MembersResult {
            roster_version: w.roster.version,
            members: self.members_of(w),
        })
    }
}
