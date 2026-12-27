//! What the daemon keeps per workspace, and how it is stored (section 11):
//! `workspaces/<id>/{workspace.json, workspace.key?, roster.bin, grants.json, invites.json, inbox.json,
//! sessions.json, mail/<mail id>[.<sender machine>].json, tasks/<task id>.json}`.
//!
//! Each mail and each task is its own file, so one change writes one small file and never the whole
//! history. The inbox refers to mail and tasks by id (a mail is stored once). Growth is bounded by
//! [`Ws::prune`].
//!
//! Loading never makes a workspace vanish silently: a damaged essential file (`workspace.json`,
//! `workspace.key`, `roster.bin`) makes the workspace `damaged` (listed in `status`, every op on it
//! refused); any other damaged file is set aside as `<name>.damaged-<time>` and reported in the
//! workspace's `problems`. A damaged `grants.json` fails closed: the machine's default grant becomes
//! viewer, mail: ask.

use crate::config::StatePaths;
use serde::{Deserialize, Serialize};
use smurg_proto::ids::{InboxItemId, InviteId, MachineId, MailId, SessionId, TaskId, UserId, WorkspaceId};
use smurg_proto::invite::InviteRecord;
use smurg_proto::local::{Account, OwnPolicy, Standing, WorkspaceGone, WorkspaceInfo};
use smurg_proto::roster::{Roster, SignedRoster};
use smurg_proto::types::{
    Grant, InboxItem, InboxItemKind, Mail, MailKind, MailView, SessionInfo, SessionStatus, Task, TaskAgent,
    TaskSpec, TaskState,
};
use smurg_proto::{SigningKey, VerifyingKey};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `workspace.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceMeta {
    /// The id.
    pub id: WorkspaceId,
    /// The display name.
    pub name: String,
    /// The folder on this machine (absolute).
    pub folder: PathBuf,
    /// ms since the epoch.
    pub created_at: u64,
    /// The pinned workspace verify key (hex).
    pub verify_key: String,
    /// The relay origin the workspace lives at (set when it was created while logged in, or joined).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

/// A mail as this machine keeps it (`mail/<file>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailRec {
    /// The mail.
    pub mail: Mail,
    /// The order of arrival on this machine.
    pub seq: u64,
    /// When it arrived or was made here (ms since the epoch; this machine's clock).
    #[serde(default)]
    pub at: u64,
    /// The machine that sent it; `None` for mail made on this machine. With the id it is the mail's
    /// key: two machines cannot shadow each other's mail by reusing an id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_machine: Option<MachineId>,
    /// The local session whose mailbox holds it (a mail to an agent of this machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<SessionId>,
    /// The local session that sent it (for the interface's mail view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<SessionId>,
    /// Read by the recipient agent.
    #[serde(default)]
    pub read: bool,
    /// Waiting in the owner's inbox for a grant decision.
    #[serde(default)]
    pub held: bool,
    /// A question the agent whose mailbox holds it has read and not replied to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unanswered: bool,
    /// The agent ended a turn with this question unanswered: the owner (an inbox item) and the
    /// sender were told, once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unanswered_told: bool,
    /// Set when the mail is for another machine: the sender's outbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox: Option<Outbox>,
}

/// A mail's key: its id and the machine that sent it (`None`: this machine).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MailKey {
    /// The id.
    pub id: MailId,
    /// The sending machine; `None` for this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MachineId>,
}

impl MailRec {
    /// The agent whose mailbox holds it has read it: a question now waits for that agent's reply.
    pub fn read_by_agent(&mut self) {
        self.read = true;
        if self.mail.kind == smurg_proto::types::MailKind::Question {
            self.unanswered = true;
        }
    }

    /// The key.
    pub fn key(&self) -> MailKey {
        MailKey {
            id: self.mail.id,
            from: self.from_machine,
        }
    }

    /// True when the mail is still to be sent to some machine.
    pub fn outbox_open(&self) -> bool {
        self.outbox.as_ref().is_some_and(|o| {
            o.machines
                .iter()
                .any(|m| !o.acked.contains(m) && !o.refused.contains(m))
        })
    }
}

impl MailKey {
    /// The file name in `mail/`.
    pub fn file_name(&self) -> String {
        match &self.from {
            Some(m) => format!("{}.{m}.json", self.id),
            None => format!("{}.json", self.id),
        }
    }
}

/// The outbox state of a mail for another machine (the peer step sends and resends it).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outbox {
    /// The machines it goes to (a mail to a person goes to each of their machines).
    pub machines: Vec<MachineId>,
    /// The machines that acknowledged it.
    #[serde(default)]
    pub acked: Vec<MachineId>,
    /// The machines that refused it for good (no such agent, not allowed, too large): not resent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<MachineId>,
    /// The machines where it waits in the owner's inbox, as each last said (its acknowledgement,
    /// then its notice of the owner's answer, or a reply).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<MachineId>,
}

/// A task as this machine keeps it (`tasks/<id>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRec {
    /// The task.
    pub task: Task,
    /// The local session working on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<SessionId>,
    /// The local session that gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<SessionId>,
    /// The machine that offered it (a task this machine runs for another machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_machine: Option<MachineId>,
    /// A state change the requester's machine has not acknowledged yet (`TaskUpdate`).
    #[serde(default)]
    pub update_pending: bool,
    /// How deep in a chain of tasks this one is: 1 for a task an agent or a person gave, 2 for a task
    /// the worker of a depth-1 task gave, ... ([`MAX_TASK_DEPTH`]).
    #[serde(default = "one")]
    pub depth: u8,
    /// True when the chain of tasks began with the requester machine's owner (`TaskSpec.owner_chain`,
    /// taken from a peer only when the requester is this machine's own account). A task session runs
    /// with standing `owner` only then.
    #[serde(default)]
    pub owner_chain: bool,
    /// The running agent of this machine the task is given to (`TaskSpec.to_agent`); `None`: the task
    /// starts a session of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_agent: Option<TaskAgent>,
    /// For a task this machine gave to another machine of its account: what that machine said of its
    /// worker (`TaskUpdate.for_member`): true when the worker works for another member. `None` until a
    /// machine of this change says it ([`TaskRec::owner_chain`] decides then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_for_member: Option<bool>,
}

impl TaskRec {
    /// For a task this machine runs (`TaskUpdate.for_member`): whether its worker session works for
    /// another member (its standing is `member`), from the session's record; `None` while it has no
    /// worker, and always `None` when the task came from another account than that of the machine
    /// `me`: a standing never leaves the account (only a requester of the same account reads it).
    pub fn worker_is_member(&self, w: &Ws, me: &MachineId) -> Option<bool> {
        if !w.own_account(me, &self.task.from_user) {
            return None;
        }
        let worker = self.worker?;
        let rec = w.sessions.iter().find(|r| r.info.id == worker)?;
        Some(rec.standing == Some(smurg_proto::local::Standing::Member))
    }
}

fn one() -> u8 {
    1
}

/// The deepest chain of tasks: the worker of a task at this depth may not start another one.
pub const MAX_TASK_DEPTH: u8 = 2;

/// A session record (`sessions.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRec {
    /// What the API shows.
    pub info: SessionInfo,
    /// The working directory (absolute; never leaves the machine).
    pub cwd: PathBuf,
    /// The task this session was started for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskId>,
    /// The session's standing, written when the record is made and never changed (`None` in records
    /// of smurg 0.8.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<Standing>,
    /// The process id of a registered Claude Code (`None` for a session smurg started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_pid: Option<u32>,
    /// True once that registered Claude Code ran `smurg session leave`: the plugin does not register it
    /// again by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    /// True when the session ended because the daemon started again (it was live when the daemon
    /// stopped); false when the daemon saw it end, and in older state files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended_by_restart: bool,
    /// When the session ended (ms since the epoch); `None` while it runs, and in older state files
    /// (the load sets it then). An ended session leaves the list [`ENDED_KEEP_MS`] after this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
}

/// An inbox item as stored (`inbox.json`): mail and tasks by reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredItem {
    /// The id.
    pub id: InboxItemId,
    /// ms since the epoch.
    pub created_at: u64,
    /// What it is.
    pub item: StoredKind,
}

/// What a stored inbox item is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredKind {
    /// Held mail.
    HeldMail {
        /// The mail.
        mail: MailKey,
    },
    /// A held task.
    HeldTask {
        /// The task.
        task: TaskId,
    },
    /// Mail to the person.
    PersonMail {
        /// The mail.
        mail: MailKey,
    },
    /// A session waits.
    WaitingSession {
        /// The session.
        session: SessionInfo,
    },
    /// An agent read a question and ended its turn without a reply.
    UnansweredQuestion {
        /// The session.
        session: SessionId,
        /// The question.
        mail: MailKey,
    },
    /// Mail for an agent that exited.
    OrphanResult {
        /// The mail.
        mail: MailKey,
    },
    /// A machine of an account that is already a member asks to join.
    MachineJoin {
        /// The account.
        user_id: UserId,
        /// The account's name.
        name: String,
        /// The account's email.
        email: String,
        /// The machine's Noise key.
        noise_key: [u8; 32],
        /// The name the machine asked for.
        machine_name: String,
        /// The invite of the request.
        invite: InviteId,
        /// The account is not a member yet (it came with the workspace's code).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_member: bool,
    },
    /// A problem to know about.
    Problem {
        /// One line.
        message: String,
    },
}

impl StoredKind {
    /// True for the items that wait for an allow or deny (they are never dropped to make room).
    pub fn is_decision(&self) -> bool {
        matches!(
            self,
            StoredKind::HeldMail { .. } | StoredKind::HeldTask { .. } | StoredKind::MachineJoin { .. }
        )
    }
}

/// Everything the daemon holds for one workspace.
pub struct Ws {
    /// `workspace.json`.
    pub meta: WorkspaceMeta,
    /// `workspace.key` (only on the owner's machine).
    pub key: Option<SigningKey>,
    /// The pinned verify key.
    pub verify_key: VerifyingKey,
    /// The verified roster.
    pub roster: Roster,
    /// The roster as signed (`roster.bin`).
    pub signed: SignedRoster,
    /// `grants.json`: the grant of each other member on this machine.
    pub grants: BTreeMap<UserId, Grant>,
    /// `mail/`.
    pub mail: Vec<MailRec>,
    /// `tasks/`.
    pub tasks: Vec<TaskRec>,
    /// `inbox.json`.
    pub inbox: Vec<StoredItem>,
    /// `sessions.json`.
    pub sessions: Vec<SessionRec>,
    /// `invites.json` (only on the owner's machine).
    pub invites: Vec<InviteRecord>,
    /// Problems found at load or since (not stored): shown in `status`.
    pub problems: Vec<String>,
    /// `grants.json` was damaged at load and set aside (not stored): the daemon then closes the
    /// machine's default grant.
    pub grants_damaged: bool,
}

/// The most exited sessions kept in `sessions.json`.
pub const MAX_EXITED_SESSIONS: usize = 100;
/// How long an ended session stays in the list (a day): long enough to read its last screen and to
/// see that it ended, short enough that the list does not fill with sessions of no use. A person (or
/// a member with the role `agent` here) removes one earlier with `session.close`.
pub const ENDED_KEEP_MS: u64 = 24 * 3600 * 1000;
/// Read mail older than this is pruned (30 days).
pub const PRUNE_AGE_MS: u64 = 30 * 24 * 3600 * 1000;
/// At most this many read mail and finished tasks are kept per workspace (the oldest go first).
pub const PRUNE_KEEP: usize = 5000;
/// At most this many informational inbox items (person mail, orphan mail, waiting sessions,
/// problems) are kept; held items and join requests are never dropped (they are capped per sender).
pub const MAX_INFO_ITEMS: usize = 1000;

impl Ws {
    /// The folder's display name.
    pub fn folder_name(&self) -> String {
        self.meta
            .folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "folder".to_string())
    }

    /// The account of this machine in the roster.
    pub fn my_user(&self, machine: &MachineId) -> Option<UserId> {
        self.roster.machine(machine).map(|m| m.user_id.clone())
    }

    /// True when `user` is the account of the machine `me`: the same person, whichever of their
    /// machines. Without a roster entry for this machine (a local account) it is the local account.
    pub fn own_account(&self, me: &MachineId, user: &UserId) -> bool {
        &self.my_user(me).unwrap_or_else(crate::local_user) == user
    }

    /// The member name of an account, or the account id when it is not a member.
    pub fn member_name(&self, user: &UserId) -> String {
        self.roster
            .member(user)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| user.to_string())
    }

    /// The email of an account (empty when unknown).
    pub fn member_email(&self, user: &UserId) -> String {
        self.roster
            .member(user)
            .map(|m| m.email.clone())
            .unwrap_or_default()
    }

    /// The local API view of a mail, on the machine `me`.
    pub fn mail_view(&self, r: &MailRec, me: &MachineId) -> MailView {
        MailView {
            from_member: self.member_name(&r.mail.from_user),
            from_email: self.member_email(&r.mail.from_user),
            // Mail an agent of this account wrote for another member is that member's text.
            from_own: self.own_account(me, &r.mail.from_user) && !r.mail.for_member,
            read: r.read,
            held: r.held || r.outbox.as_ref().is_some_and(|o| !o.held.is_empty()),
            reply_command: match (r.mail.kind, r.mail.task) {
                // A task given to a running agent is finished with `task done`, never replied to.
                (MailKind::Task, Some(t)) => {
                    format!("smurg task done --id {t} --outcome succeeded|failed --body-file <file>")
                }
                _ => format!("smurg reply --id {} --body-file <file>", r.mail.id),
            },
            mail: r.mail.clone(),
        }
    }

    /// The mail with this key.
    pub fn mail_get(&self, k: &MailKey) -> Option<&MailRec> {
        self.mail.iter().find(|m| &m.key() == k)
    }

    /// The mail with this key.
    pub fn mail_key_mut(&mut self, k: &MailKey) -> Option<&mut MailRec> {
        self.mail.iter_mut().find(|m| &m.key() == k)
    }

    /// Mail made on this machine with this id.
    pub fn mail_mut(&mut self, id: &MailId) -> Option<&mut MailRec> {
        self.mail_key_mut(&MailKey { id: *id, from: None })
    }

    /// The task with this id.
    pub fn task_mut(&mut self, id: &TaskId) -> Option<&mut TaskRec> {
        self.tasks.iter_mut().find(|t| &t.task.id == id)
    }

    /// The task with this id.
    pub fn task_get(&self, id: &TaskId) -> Option<&TaskRec> {
        self.tasks.iter().find(|t| &t.task.id == id)
    }

    /// The next arrival number.
    pub fn next_seq(&self) -> u64 {
        self.mail.iter().map(|m| m.seq).max().unwrap_or(0) + 1
    }

    /// Unread, delivered mail in a session's mailbox, oldest first.
    pub fn unread(&self, session: &SessionId) -> Vec<&MailRec> {
        let mut v: Vec<&MailRec> = self
            .mail
            .iter()
            .filter(|m| m.mailbox.as_ref() == Some(session) && !m.read && !m.held)
            .collect();
        v.sort_by_key(|m| m.seq);
        v
    }

    /// The inbox item with this id.
    pub fn inbox_index(&self, id: &InboxItemId) -> Option<usize> {
        self.inbox.iter().position(|i| &i.id == id)
    }

    /// The task spec of a stored task (for a held task's inbox view).
    fn spec_of(rec: &TaskRec) -> TaskSpec {
        let t = &rec.task;
        TaskSpec {
            id: t.id,
            workspace: t.workspace,
            from: t.from.clone(),
            from_user: t.from_user.clone(),
            title: t.title.clone(),
            spec: t.spec.clone(),
            worktree: t.worktree.clone(),
            created_at: t.created_at,
            depth: rec.depth,
            owner_chain: rec.owner_chain,
            to_agent: rec.to_agent.clone(),
        }
    }

    /// The API view of a stored inbox item (whole); `None` when what it refers to is gone.
    pub fn inbox_view(&self, i: &StoredItem) -> Option<InboxItem> {
        let mail = |k: &MailKey| self.mail_get(k).map(|r| r.mail.clone());
        let item = match &i.item {
            StoredKind::HeldMail { mail: k } => {
                let m = mail(k)?;
                InboxItemKind::HeldMail {
                    from_member: self.member_name(&m.from_user),
                    mail: m,
                }
            }
            StoredKind::PersonMail { mail: k } => {
                let m = mail(k)?;
                InboxItemKind::PersonMail {
                    from_member: self.member_name(&m.from_user),
                    mail: m,
                }
            }
            StoredKind::OrphanResult { mail: k } => InboxItemKind::OrphanResult { mail: mail(k)? },
            StoredKind::HeldTask { task } => {
                let t = self.task_get(task)?;
                let spec = Self::spec_of(t);
                InboxItemKind::HeldTask {
                    from_member: self.member_name(&t.task.from_user),
                    task: spec,
                }
            }
            StoredKind::WaitingSession { session } => InboxItemKind::WaitingSession {
                session: session.clone(),
            },
            StoredKind::UnansweredQuestion { session, mail: k } => {
                let m = mail(k)?;
                InboxItemKind::UnansweredQuestion {
                    session: self.sessions.iter().find(|r| r.info.id == *session)?.info.clone(),
                    from_member: self.member_name(&m.from_user),
                    mail: m,
                }
            }
            StoredKind::MachineJoin {
                user_id,
                name,
                email,
                noise_key,
                machine_name,
                invite,
                new_member,
            } => {
                let machine_id = MachineId::from_noise_key(noise_key);
                InboxItemKind::MachineJoin {
                    user_id: user_id.clone(),
                    name: name.clone(),
                    email: email.clone(),
                    machine_id,
                    machine_name: machine_name.clone(),
                    key_fingerprint: machine_id.to_string().chars().take(16).collect(),
                    // Somebody new with an invite waits only for a place in the owner's plan.
                    via: match new_member {
                        true if self.invites.iter().any(|i| i.invite_id == *invite && !i.asks()) => {
                            "an invite link".to_string()
                        }
                        true => "the workspace's code".to_string(),
                        false => format!("invite {invite}"),
                    },
                    new_member: *new_member,
                }
            }
            StoredKind::Problem { message } => InboxItemKind::Problem {
                message: message.clone(),
            },
        };
        Some(InboxItem {
            id: i.id,
            workspace: self.meta.id,
            created_at: i.created_at,
            item,
            truncated: false,
        })
    }

    /// The inbox in its preview form, oldest first (`inbox.list`, the `inbox` event).
    pub fn inbox_previews(&self) -> Vec<InboxItem> {
        let mut items: Vec<InboxItem> = self
            .inbox
            .iter()
            .filter_map(|i| self.inbox_view(i))
            .map(InboxItem::preview)
            .collect();
        items.sort_by_key(|i| i.created_at);
        items
    }

    /// Adds an inbox item; informational items beyond [`MAX_INFO_ITEMS`] drop the oldest one.
    pub fn push_item(&mut self, item: StoredKind) -> Option<InboxItemId> {
        let id = InboxItemId::from_random_bytes(crate::util::random8().ok()?);
        self.inbox.push(StoredItem {
            id,
            created_at: crate::util::now_ms(),
            item,
        });
        let info = self.inbox.iter().filter(|i| !i.item.is_decision()).count();
        if info > MAX_INFO_ITEMS
            && let Some(pos) = self.inbox.iter().position(|i| !i.item.is_decision())
        {
            self.inbox.remove(pos);
        }
        Some(id)
    }

    /// The API view of the workspace, as machine `me` has it.
    pub fn info(&self, online: bool, me: &MachineId) -> WorkspaceInfo {
        WorkspaceInfo {
            id: self.meta.id,
            name: self.meta.name.clone(),
            folder: self.meta.folder.to_string_lossy().into_owned(),
            owner: self.key.is_some(),
            roster_version: self.roster.version,
            online,
            damaged: None,
            problems: self.problems.clone(),
            gone: self.gone(me),
            members: Some(u32::try_from(self.roster.members.len()).unwrap_or(u32::MAX)),
            unshared: false,
        }
    }

    /// Why machine `me` is no longer part of the workspace, if it is not: a roster that lists no
    /// machine at all is the last one its owner signed before removing it (the workspace ended).
    pub fn gone(&self, me: &MachineId) -> Option<WorkspaceGone> {
        if self.roster.machine(me).is_some() {
            None
        } else if self.roster.machines.is_empty() {
            Some(WorkspaceGone::Ended)
        } else {
            Some(WorkspaceGone::Removed)
        }
    }

    /// Takes the ended sessions that ended more than [`ENDED_KEEP_MS`] before `now` off the list.
    /// Returns their ids.
    pub fn prune_ended(&mut self, now: u64) -> Vec<SessionId> {
        let mut gone = Vec::new();
        self.sessions.retain(|r| {
            let old = r.info.status == SessionStatus::Exited
                && r.ended_at.is_some_and(|t| now.saturating_sub(t) >= ENDED_KEEP_MS);
            if old {
                gone.push(r.info.id);
            }
            !old
        });
        gone
    }

    /// Keeps the session records bounded: every live record, and the newest exited ones.
    pub fn trim_sessions(&mut self) {
        let exited = self
            .sessions
            .iter()
            .filter(|s| s.info.status == SessionStatus::Exited)
            .count();
        if exited > MAX_EXITED_SESSIONS {
            let mut drop = exited - MAX_EXITED_SESSIONS;
            self.sessions.retain(|s| {
                if drop > 0 && s.info.status == SessionStatus::Exited {
                    drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    /// Prunes what is done with (section 11): read mail older than [`PRUNE_AGE_MS`] or beyond the
    /// newest [`PRUNE_KEEP`], finished tasks the same way. Mail still in an outbox, held mail, unread
    /// mail and mail an inbox item refers to are kept. Returns the files to remove.
    pub fn prune(&mut self, now: u64) -> (Vec<MailKey>, Vec<TaskId>) {
        let referenced: std::collections::HashSet<MailKey> = self
            .inbox
            .iter()
            .filter_map(|i| match &i.item {
                StoredKind::HeldMail { mail }
                | StoredKind::PersonMail { mail }
                | StoredKind::OrphanResult { mail } => Some(*mail),
                _ => None,
            })
            .collect();
        let done_mail = |r: &MailRec| {
            let finished = match &r.outbox {
                Some(_) => !r.outbox_open(),
                None => r.read || r.mailbox.is_none(),
            };
            finished && !r.held && !referenced.contains(&r.key())
        };
        let mut cands: Vec<(u64, MailKey)> = self
            .mail
            .iter()
            .filter(|r| done_mail(r))
            .map(|r| (r.at, r.key()))
            .collect();
        cands.sort();
        let over = cands.len().saturating_sub(PRUNE_KEEP);
        let gone_mail: std::collections::HashSet<MailKey> = cands
            .iter()
            .enumerate()
            .filter(|(i, (at, _))| *i < over || now.saturating_sub(*at) > PRUNE_AGE_MS)
            .map(|(_, (_, k))| *k)
            .collect();
        self.mail.retain(|r| !gone_mail.contains(&r.key()));

        let mut tcands: Vec<(u64, TaskId)> = self
            .tasks
            .iter()
            .filter(|t| t.task.state.is_final() && !t.update_pending)
            .map(|t| (t.task.updated_at, t.task.id))
            .collect();
        tcands.sort();
        let over = tcands.len().saturating_sub(PRUNE_KEEP);
        let gone_tasks: std::collections::HashSet<TaskId> = tcands
            .iter()
            .enumerate()
            .filter(|(i, (at, _))| *i < over || now.saturating_sub(*at) > PRUNE_AGE_MS)
            .map(|(_, (_, id))| *id)
            .collect();
        self.tasks.retain(|t| !gone_tasks.contains(&t.task.id));
        (gone_mail.into_iter().collect(), gone_tasks.into_iter().collect())
    }

    /// The held mail and tasks from one member: how many and how many bytes.
    pub fn held_from(&self, user: &UserId) -> (usize, usize) {
        let mut n = 0;
        let mut bytes = 0;
        for r in &self.mail {
            if r.held && &r.mail.from_user == user {
                n += 1;
                bytes += r.mail.body.len() + r.mail.subject.len();
            }
        }
        for t in &self.tasks {
            if t.task.state == TaskState::Held && &t.task.from_user == user {
                n += 1;
                bytes += t.task.spec.len() + t.task.title.len();
            }
        }
        (n, bytes)
    }
}

/// The file names of a workspace.
pub struct WsFiles {
    dir: PathBuf,
}

impl WsFiles {
    /// The files of workspace `id`.
    pub fn new(paths: &StatePaths, id: &WorkspaceId) -> Self {
        WsFiles {
            dir: paths.workspace(id),
        }
    }
    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// One file.
    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
    /// The file of one mail.
    pub fn mail(&self, k: &MailKey) -> PathBuf {
        self.dir.join("mail").join(k.file_name())
    }
    /// The file of one task.
    pub fn task(&self, id: &TaskId) -> PathBuf {
        self.dir.join("tasks").join(format!("{id}.json"))
    }
}

/// Serializes as pretty JSON bytes.
pub fn json_bytes<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_else(|_| b"null".to_vec())
}

/// Serializes as compact JSON bytes (mail and task files).
pub fn json_compact<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_else(|_| b"null".to_vec())
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> std::io::Result<T> {
    match std::fs::read(path) {
        Ok(b) => {
            serde_json::from_slice(&b).map_err(|e| std::io::Error::other(format!("{}: {e}", path.display())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// True when the `grants.json` of a workspace directory exists and cannot be read (its load sets it
/// aside and closes the machine's default grant).
fn grants_file_damaged(dir: &Path) -> bool {
    read_json::<BTreeMap<UserId, Grant>>(&dir.join("grants.json")).is_err()
}

/// Removes the temporary files an interrupted atomic write left (`.<name>.<hex>.tmp`) in `dir`.
pub fn remove_temp_files(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            let n = n.to_string_lossy();
            if n.starts_with('.') && n.ends_with(".tmp") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Sets a damaged file aside as `<name>.damaged-<time>`; returns the new name.
pub(crate) fn set_aside(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new = format!("{name}.damaged-{}", crate::util::now_ms());
    let _ = std::fs::rename(path, path.with_file_name(&new));
    new
}

/// Reads a non-essential file; a damaged one is set aside, the default is used and a problem noted.
fn read_or_set_aside<T: for<'de> Deserialize<'de> + Default>(
    path: &Path,
    problems: &mut Vec<String>,
    what_then: &str,
) -> T {
    match read_json(path) {
        Ok(v) => v,
        Err(e) => {
            let new = set_aside(path);
            eprintln!("smurg daemon: {e}; set aside as {new}");
            problems.push(format!(
                "{} was damaged and set aside as {new}: {what_then}",
                file_name(path)
            ));
            T::default()
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads every `*.json` record of a directory; damaged ones are set aside.
fn read_records<T: for<'de> Deserialize<'de>>(dir: &Path, problems: &mut Vec<String>, what: &str) -> Vec<T> {
    remove_temp_files(dir);
    let mut out = Vec::new();
    let mut damaged = 0;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        match std::fs::read(&p)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()))
        {
            Ok(v) => out.push(v),
            Err(err) => {
                let new = set_aside(&p);
                eprintln!("smurg daemon: {}: {err}; set aside as {new}", p.display());
                damaged += 1;
            }
        }
    }
    if damaged > 0 {
        problems.push(format!(
            "{damaged} damaged {what} file(s) in {} were set aside (*.damaged-<time>)",
            file_name(dir)
        ));
    }
    out
}

/// Why a workspace directory could not be loaded: an essential file is damaged.
#[derive(Debug, Clone)]
pub struct Damaged {
    /// The workspace id (from the directory name).
    pub id: WorkspaceId,
    /// The folder, when `workspace.json` could be read.
    pub folder: String,
    /// What is wrong, naming the file.
    pub message: String,
}

impl Damaged {
    /// The API view.
    pub fn info(&self) -> WorkspaceInfo {
        WorkspaceInfo {
            id: self.id,
            name: "(damaged)".into(),
            folder: self.folder.clone(),
            owner: false,
            roster_version: 0,
            online: false,
            damaged: Some(self.message.clone()),
            problems: Vec::new(),
            gone: None,
            members: None,
            unshared: false,
        }
    }
}

/// The result of loading one workspace directory.
pub enum LoadedWs {
    /// Loaded; the sessions that were live when the daemon stopped are listed (they are `exited` now).
    Ok(Box<Ws>, Vec<SessionId>),
    /// An essential file is damaged.
    Damaged(Damaged),
}

/// Loads one workspace directory (blocking). Sessions that were not `exited` are marked `exited`
/// (sessions do not survive a daemon restart, section 7) and returned, so the daemon handles their exit
/// (their tasks become `lost`, their unread mail goes to the inbox).
///
/// `close_default` runs when the essential files loaded and `grants.json` is damaged, just before that
/// file is set aside: the daemon closes the machine's default grant there, so a daemon that dies in
/// between has closed it already. When it fails, nothing is set aside and its error is returned.
pub fn load_workspace(
    dir: &Path,
    close_default: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<LoadedWs> {
    remove_temp_files(dir);
    let dir_id: Option<WorkspaceId> = dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.parse().ok());
    let meta_raw = std::fs::read(dir.join("workspace.json"));
    let essential = |file: &str, e: String, folder: String| -> std::io::Result<LoadedWs> {
        match dir_id {
            Some(id) => Ok(LoadedWs::Damaged(Damaged {
                id,
                folder,
                message: format!("{file} is damaged: {e}"),
            })),
            None => Err(std::io::Error::other(format!("{file}: {e}"))),
        }
    };
    let meta: WorkspaceMeta = match meta_raw
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
    {
        Ok(m) => m,
        Err(e) => return essential("workspace.json", e, String::new()),
    };
    let folder = meta.folder.to_string_lossy().into_owned();
    if dir_id.is_some_and(|d| d != meta.id) {
        return essential("workspace.json", "its id is not the directory's".into(), folder);
    }
    let vk = hex::decode(&meta.verify_key)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .and_then(|b| VerifyingKey::from_bytes(&b).ok());
    let Some(verify_key) = vk else {
        return essential("workspace.json", "bad verify_key".into(), folder);
    };
    let key = match std::fs::read_to_string(dir.join("workspace.key")) {
        Ok(s) => {
            let b = hex::decode(s.trim())
                .ok()
                .and_then(|b| <[u8; 32]>::try_from(b).ok());
            let Some(b) = b else {
                return essential("workspace.key", "malformed".into(), folder);
            };
            let k = SigningKey::from_bytes(&b);
            if k.verifying_key() != verify_key {
                return essential(
                    "workspace.key",
                    "it does not match the pinned verify key".into(),
                    folder,
                );
            }
            Some(k)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return essential("workspace.key", e.to_string(), folder),
    };
    let signed = match std::fs::read(dir.join("roster.bin"))
        .map_err(|e| e.to_string())
        .and_then(|b| SignedRoster::from_bytes(&b).map_err(|e| e.to_string()))
    {
        Ok(s) => s,
        Err(e) => return essential("roster.bin", e, folder),
    };
    let roster = match signed.verify_for(&verify_key, &meta.id) {
        Ok(r) => r,
        Err(e) => return essential("roster.bin", e.to_string(), folder),
    };
    if grants_file_damaged(dir) {
        close_default()?;
    }
    let mut problems = Vec::new();
    let grants: BTreeMap<UserId, Grant> = read_or_set_aside(
        &dir.join("grants.json"),
        &mut problems,
        "every member is viewer with mail: ask on this machine until you open it again \
         (smurg grant --default --mail allow); the grants you had set for single members are in the \
         set-aside file and are not applied, so after opening it, set again those that should ask \
         (smurg grant <member> --mail ask)",
    );
    let grants_damaged = !problems.is_empty();
    let inbox: Vec<StoredItem> =
        read_or_set_aside(&dir.join("inbox.json"), &mut problems, "the inbox starts empty");
    let mut sessions: Vec<SessionRec> = read_or_set_aside(
        &dir.join("sessions.json"),
        &mut problems,
        "the list of past sessions starts empty",
    );
    let invites: Vec<InviteRecord> = read_or_set_aside(
        &dir.join("invites.json"),
        &mut problems,
        "every invite is gone: make new ones",
    );
    let mut mail: Vec<MailRec> = read_records(&dir.join("mail"), &mut problems, "mail");
    mail.sort_by_key(|m| m.seq);
    let now = crate::util::now_ms();
    for m in &mut mail {
        if m.at == 0 {
            m.at = now;
        }
    }
    let tasks: Vec<TaskRec> = read_records(&dir.join("tasks"), &mut problems, "task");
    let mut was_live = Vec::new();
    for s in &mut sessions {
        if s.info.status != SessionStatus::Exited {
            s.info.status = SessionStatus::Exited;
            s.ended_by_restart = true;
            was_live.push(s.info.id);
        }
        // A record from before `ended_at` (or of a session that ended with the daemon) counts from
        // now: it leaves the list a day after this start.
        if s.ended_at.is_none() {
            s.ended_at = Some(now);
        }
    }
    Ok(LoadedWs::Ok(
        Box::new(Ws {
            meta,
            key,
            verify_key,
            roster,
            signed,
            grants,
            mail,
            tasks,
            inbox,
            sessions,
            invites,
            problems,
            grants_damaged,
        }),
        was_live,
    ))
}

/// `credentials.json`: the relay account (written by the login step).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials {
    /// The account.
    pub account: Account,
    /// The relay session token.
    pub session_token: String,
}

/// `config.json`. Unknown fields are ignored, so an older smurg reads a newer file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeConfig {
    /// This machine's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    /// The relay origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// The machine's default grant for members without a grant of their own, in every workspace;
    /// `None` is [`Grant::MEMBER_DEFAULT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_default: Option<Grant>,
    /// A Claude Code opened in a workspace folder becomes an agent by itself; `None` is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_register: Option<bool>,
    /// The plugin approves an agent's own messages (`send`, `reply`, `task start`, `task done`)
    /// without Claude Code's question; `None` is on. The plugin's hook reads it from the file itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_messages: Option<bool>,
    /// Other members read the conversations of this machine's registered sessions and, with the
    /// role `agent`, write them prompts (section 7a); `None` is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_conversations: Option<bool>,
    /// What this computer lets the other computers of its owner's account do (section 6a); `None` is
    /// [`OwnPolicy::Allow`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_computers: Option<OwnPolicy>,
    /// The agent a session starts with when none is asked for (section 7b); `None` is the first agent
    /// whose command is found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<smurg_proto::types::AgentKind>,
}

/// What the owner decided about another computer of the account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// It may use this computer.
    Allowed,
    /// It waits for the owner's word.
    Waiting,
    /// It may not.
    Blocked,
}

/// Another computer of the account that this one has met.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownComputer {
    /// Its machine id.
    pub machine_id: MachineId,
    /// Its Noise key, as hex: what the decision is about.
    pub key: String,
    /// Its name, as it last said.
    pub name: String,
    /// The decision.
    pub decision: Decision,
    /// When it was first met (milliseconds since the epoch).
    pub first_seen: u64,
    /// When a channel to it last came up.
    pub last_seen: u64,
}

/// `computers.json`: the other computers of one account that this computer has met, and what its
/// owner decided about each. A list written for another account is not used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computers {
    /// The account the list belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<UserId>,
    /// The computers, the ones first met first.
    #[serde(default)]
    pub computers: Vec<KnownComputer>,
}

/// Reads `computers.json` (blocking); an empty list when there is none. An error means that the file
/// is there and cannot be read: the caller sets it aside and no longer lets new computers in by itself.
pub fn load_computers(path: &Path) -> std::io::Result<Computers> {
    read_json(path)
}

/// Reads `config.json` (blocking).
pub fn load_node_config(path: &Path) -> std::io::Result<NodeConfig> {
    read_json(path)
}

/// Reads `credentials.json` (blocking); `None` when not logged in.
pub fn load_credentials(path: &Path) -> std::io::Result<Option<Credentials>> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| std::io::Error::other(format!("credentials.json: {e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use smurg_proto::roster::{Machine, Member, MemberRole};
    use smurg_proto::types::SessionKind;

    /// Writes a loadable workspace (`workspace.json`, `roster.bin`) with the id `[1; 16]` into `d`.
    pub(crate) fn fixture(d: &Path) -> (WorkspaceId, SignedRoster) {
        let key = SigningKey::from_bytes(&[4; 32]);
        let id = WorkspaceId::from_random_bytes([1; 16]);
        let user = UserId::new("local").unwrap();
        let mid = MachineId::from_noise_key(&[7; 32]);
        let roster = Roster::new_workspace(
            id,
            "w",
            Member {
                user_id: user.clone(),
                name: "me".into(),
                email: String::new(),
                role: MemberRole::Owner,
            },
            Machine {
                machine_id: mid,
                user_id: user,
                name: "box".into(),
                noise_key: [7; 32],
                added_at: 0,
            },
            0,
        );
        let signed = SignedRoster::sign(&roster, &key).unwrap();
        let meta = WorkspaceMeta {
            id,
            name: "w".into(),
            folder: d.to_path_buf(),
            created_at: 0,
            verify_key: hex::encode(key.verifying_key().to_bytes()),
            relay: None,
        };
        std::fs::write(d.join("workspace.json"), json_bytes(&meta)).unwrap();
        std::fs::write(d.join("roster.bin"), signed.to_bytes().unwrap()).unwrap();
        (id, signed)
    }

    fn rec(d: &Path) -> SessionRec {
        SessionRec {
            info: SessionInfo {
                id: SessionId::from_random_bytes([1; 8]),
                name: "claude-1".into(),
                machine: MachineId::from_noise_key(&[7; 32]),
                kind: SessionKind::Claude,
                status: SessionStatus::Working,
                title: None,
                folder: "w".into(),
                branch: None,
                created_at: 1,
                cols: 80,
                rows: 24,
                external: false,
                agent: None,
            },
            cwd: d.to_path_buf(),
            task: None,
            standing: Some(Standing::Owner),
            claude_pid: None,
            left: false,
            ended_by_restart: false,
            ended_at: None,
        }
    }

    /// An ended session leaves the list a day after it ended; one that runs never does. A record from
    /// before `ended_at` counts from the load. The roster says whether this machine is still part of
    /// the workspace.
    #[test]
    fn ended_sessions_leave_the_list_and_gone_workspaces_say_why() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&d).unwrap();
        fixture(&d);
        let mut old = rec(&d);
        old.info.status = SessionStatus::Exited;
        let mut live = rec(&d);
        live.info.id = SessionId::from_random_bytes([2; 8]);
        std::fs::write(d.join("sessions.json"), json_bytes(&vec![old, live])).unwrap();
        let LoadedWs::Ok(mut ws, _) = load_workspace(&d, &mut || Ok(())).unwrap() else {
            panic!("damaged")
        };
        let loaded_at = ws.sessions[0].ended_at.unwrap();
        assert!(ws.sessions.iter().all(|r| r.ended_at.is_some()));
        // The live one was ended by the restart: both count from the load.
        assert!(ws.prune_ended(loaded_at + ENDED_KEEP_MS - 1).is_empty());
        assert_eq!(ws.prune_ended(loaded_at + ENDED_KEEP_MS).len(), 2);
        assert!(ws.sessions.is_empty());
        let mut runs = rec(&d);
        runs.ended_at = None;
        ws.sessions.push(runs);
        assert!(ws.prune_ended(u64::MAX).is_empty());

        let me = MachineId::from_noise_key(&[7; 32]);
        assert_eq!(ws.gone(&me), None);
        assert_eq!(ws.info(false, &me).members, Some(1));
        let other = MachineId::from_noise_key(&[8; 32]);
        assert_eq!(ws.gone(&other), Some(WorkspaceGone::Removed));
        ws.roster.machines.clear();
        assert_eq!(ws.gone(&me), Some(WorkspaceGone::Ended));
    }

    #[test]
    fn sessions_are_marked_exited_on_load() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&d).unwrap();
        let (_, signed) = fixture(&d);
        std::fs::write(d.join("sessions.json"), json_bytes(&vec![rec(&d)])).unwrap();
        let LoadedWs::Ok(ws, live) = load_workspace(&d, &mut || Ok(())).unwrap() else {
            panic!("damaged")
        };
        assert_eq!(live.len(), 1);
        assert!(ws.key.is_none());
        assert_eq!(ws.sessions[0].info.status, SessionStatus::Exited);
        assert!(ws.sessions[0].ended_by_restart);
        assert_eq!(ws.roster.version, 1);
        // a tampered roster makes the workspace damaged, naming the file
        let mut bad = signed.clone();
        bad.signature[0] ^= 1;
        std::fs::write(d.join("roster.bin"), bad.to_bytes().unwrap()).unwrap();
        match load_workspace(&d, &mut || Ok(())).unwrap() {
            LoadedWs::Damaged(x) => assert!(x.message.starts_with("roster.bin"), "{}", x.message),
            LoadedWs::Ok(..) => panic!("a bad roster loaded"),
        }
    }

    /// Section 7b: a session record keeps its agent; one written before 0.9 (no `agent`) is Claude Code.
    #[test]
    fn records_keep_the_agent_and_old_ones_are_claude_code() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&d).unwrap();
        fixture(&d);
        let old = serde_json::to_value(rec(&d)).unwrap();
        assert!(old["info"].get("agent").is_none());
        let mut codex = rec(&d);
        codex.info.id = SessionId::from_random_bytes([2; 8]);
        codex.info.name = "codex-1".into();
        codex.info.agent = Some(smurg_proto::types::AgentKind::Codex);
        std::fs::write(
            d.join("sessions.json"),
            serde_json::to_vec(&serde_json::json!([old, codex])).unwrap(),
        )
        .unwrap();
        let LoadedWs::Ok(ws, _) = load_workspace(&d, &mut || Ok(())).unwrap() else {
            panic!("damaged")
        };
        let agents: Vec<_> = ws.sessions.iter().map(|r| r.info.agent_kind()).collect();
        assert_eq!(
            agents,
            [
                Some(smurg_proto::types::AgentKind::Claude),
                Some(smurg_proto::types::AgentKind::Codex)
            ]
        );
    }

    #[test]
    fn damaged_files_are_set_aside_and_grants_fail_closed() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(d.join("mail")).unwrap();
        fixture(&d);
        std::fs::write(d.join("inbox.json"), b"[{\"mail\": ").unwrap();
        std::fs::write(d.join("grants.json"), b"{nope").unwrap();
        std::fs::write(d.join("mail/x.json"), b"{").unwrap();
        std::fs::write(d.join(".inbox.json.abc123.tmp"), b"half").unwrap();
        // A failing close sets nothing aside.
        assert!(load_workspace(&d, &mut || Err(std::io::Error::other("no"))).is_err());
        assert!(d.join("grants.json").exists());
        let mut closed = 0;
        let LoadedWs::Ok(ws, _) = load_workspace(&d, &mut || {
            assert!(d.join("grants.json").exists(), "closed before it is set aside");
            closed += 1;
            Ok(())
        })
        .unwrap() else {
            panic!("damaged")
        };
        assert_eq!(closed, 1);
        assert!(ws.grants.is_empty(), "default grants");
        assert!(ws.grants_damaged, "the load reports the machine default closed");
        assert_eq!(ws.problems.len(), 3, "{:?}", ws.problems);
        assert!(
            ws.problems
                .iter()
                .any(|p| p.starts_with("grants.json was damaged"))
        );
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|n| n.starts_with("inbox.json.damaged-")),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    }

    #[test]
    fn a_workers_standing_goes_only_to_its_own_account() {
        use smurg_proto::types::{Address, Task, TaskState, WorktreeSpec};
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&d).unwrap();
        let (id, _) = fixture(&d);
        let LoadedWs::Ok(mut ws, _) = load_workspace(&d, &mut || Ok(())).unwrap() else {
            panic!("damaged")
        };
        let me = MachineId::from_noise_key(&[7; 32]);
        let mut worker = rec(&d);
        worker.standing = Some(Standing::Member);
        ws.sessions.push(worker);
        let task = |from_user: &str| TaskRec {
            task: Task {
                id: TaskId::derive("s", from_user),
                workspace: id,
                from: Address::Machine("other".into()),
                from_user: UserId::new(from_user).unwrap(),
                on_machine: me,
                spec: String::new(),
                worktree: WorktreeSpec::Current,
                title: String::new(),
                state: TaskState::Running,
                session: None,
                result: None,
                created_at: 0,
                updated_at: 0,
            },
            worker: Some(SessionId::from_random_bytes([1; 8])),
            requester: None,
            requester_machine: Some(MachineId::from_noise_key(&[9; 32])),
            update_pending: true,
            depth: 1,
            owner_chain: false,
            to_agent: None,
            worker_for_member: None,
        };
        // The requester is of this machine's account: it learns that the worker works for a member.
        assert_eq!(task("local").worker_is_member(&ws, &me), Some(true));
        // Another account (Bob gave a task to Alice's running agent) never learns a standing.
        assert_eq!(task("bob").worker_is_member(&ws, &me), None);
    }

    #[test]
    fn prune_keeps_what_is_not_done() {
        use smurg_proto::types::{Address, MailKind};
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&d).unwrap();
        let (id, _) = fixture(&d);
        let LoadedWs::Ok(mut ws, _) = load_workspace(&d, &mut || Ok(())).unwrap() else {
            panic!("damaged")
        };
        let sid = SessionId::from_random_bytes([1; 8]);
        let mk = |n: u64, read: bool, held: bool, at: u64| MailRec {
            mail: Mail {
                id: MailId::derive("t", &n.to_string()),
                workspace: id,
                from: Address::Machine("m".into()),
                from_user: UserId::new("u").unwrap(),
                to: Address::Session(sid),
                kind: MailKind::Status,
                subject: String::new(),
                body: String::new(),
                reply_to: None,
                thread: None,
                task: None,
                created_at: 0,
                for_member: false,
            },
            seq: n,
            at,
            from_machine: None,
            mailbox: Some(sid),
            sender: None,
            read,
            held,
            unanswered: false,
            unanswered_told: false,
            outbox: None,
        };
        let now = PRUNE_AGE_MS * 3;
        ws.mail.push(mk(1, true, false, 1)); // read and old: pruned
        ws.mail.push(mk(2, false, false, 1)); // unread: kept
        ws.mail.push(mk(3, false, true, 1)); // held: kept
        ws.mail.push(mk(4, true, false, now)); // read, recent: kept
        let (gone, _) = ws.prune(now);
        assert_eq!(gone.len(), 1);
        assert_eq!(ws.mail.len(), 3);
        for i in 0..(PRUNE_KEEP as u64 + 10) {
            ws.mail.push(mk(100 + i, true, false, now - 1000 + i));
        }
        ws.prune(now);
        assert_eq!(ws.mail.iter().filter(|m| m.read).count(), PRUNE_KEEP);
        assert_eq!(ws.mail.iter().filter(|m| !m.read).count(), 2);
    }
}
