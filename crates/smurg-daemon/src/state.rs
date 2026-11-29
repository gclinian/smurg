//! What the daemon keeps per workspace, and how it is stored (section 11):
//! `workspaces/<id>/{workspace.json, workspace.key?, roster.bin, grants.json, invites.json, mail.json,
//! tasks.json, inbox.json, sessions.json}`.

use crate::config::StatePaths;
use serde::{Deserialize, Serialize};
use smurg_proto::ids::{InboxItemId, MachineId, MailId, SessionId, TaskId, UserId, WorkspaceId};
use smurg_proto::invite::InviteRecord;
use smurg_proto::local::{Account, WorkspaceInfo};
use smurg_proto::roster::{Roster, SignedRoster};
use smurg_proto::types::{Grant, InboxItem, Mail, MailView, SessionInfo, SessionStatus, Task};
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

/// A mail as this machine keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailRec {
    /// The mail.
    pub mail: Mail,
    /// The order of arrival on this machine.
    pub seq: u64,
    /// The local session whose mailbox holds it (a mail to an agent of this machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<SessionId>,
    /// The local session that sent it (for the app's mail view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<SessionId>,
    /// Read by the recipient agent.
    #[serde(default)]
    pub read: bool,
    /// Waiting in the owner's inbox for a grant decision.
    #[serde(default)]
    pub held: bool,
    /// Set when the mail is for another machine: the sender's outbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox: Option<Outbox>,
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
}

/// A task as this machine keeps it.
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
}

/// A session record (`sessions.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRec {
    /// What the API shows.
    pub info: SessionInfo,
    /// The working directory (absolute; never leaves the machine).
    pub cwd: PathBuf,
    /// The task this session works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskId>,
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
    /// `mail.json`.
    pub mail: Vec<MailRec>,
    /// `tasks.json`.
    pub tasks: Vec<TaskRec>,
    /// `inbox.json`.
    pub inbox: Vec<InboxItem>,
    /// `sessions.json`.
    pub sessions: Vec<SessionRec>,
    /// `invites.json` (only on the owner's machine).
    pub invites: Vec<InviteRecord>,
}

/// The most exited sessions kept in `sessions.json`.
pub const MAX_EXITED_SESSIONS: usize = 100;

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

    /// The member name of an account, or the account id when it is not a member.
    pub fn member_name(&self, user: &UserId) -> String {
        self.roster
            .member(user)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| user.to_string())
    }

    /// The local API view of a mail.
    pub fn mail_view(&self, r: &MailRec) -> MailView {
        MailView {
            from_member: self.member_name(&r.mail.from_user),
            read: r.read,
            held: r.held,
            reply_command: format!("smurg reply --id {} --body-file <file>", r.mail.id),
            mail: r.mail.clone(),
        }
    }

    /// The mail with this id.
    pub fn mail_mut(&mut self, id: &MailId) -> Option<&mut MailRec> {
        self.mail.iter_mut().find(|m| &m.mail.id == id)
    }

    /// The task with this id.
    pub fn task_mut(&mut self, id: &TaskId) -> Option<&mut TaskRec> {
        self.tasks.iter_mut().find(|t| &t.task.id == id)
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

    /// The API view of the workspace.
    pub fn info(&self, online: bool) -> WorkspaceInfo {
        WorkspaceInfo {
            id: self.meta.id,
            name: self.meta.name.clone(),
            folder: self.meta.folder.to_string_lossy().into_owned(),
            owner: self.key.is_some(),
            roster_version: self.roster.version,
            online,
        }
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
}

/// Serializes as pretty JSON bytes.
pub fn json_bytes<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_else(|_| b"null".to_vec())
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

/// Loads one workspace directory (blocking). Sessions that were not `exited` are marked `exited`
/// (sessions do not survive a daemon restart, section 7); the second value tells whether any was.
pub fn load_workspace(dir: &Path) -> std::io::Result<(Ws, bool)> {
    let meta: WorkspaceMeta = serde_json::from_slice(&std::fs::read(dir.join("workspace.json"))?)
        .map_err(|e| std::io::Error::other(format!("workspace.json: {e}")))?;
    let vk_bytes: [u8; 32] = hex::decode(&meta.verify_key)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| std::io::Error::other("workspace.json: bad verify_key"))?;
    let verify_key = VerifyingKey::from_bytes(&vk_bytes)
        .map_err(|_| std::io::Error::other("workspace.json: bad verify_key"))?;
    let key = match std::fs::read_to_string(dir.join("workspace.key")) {
        Ok(s) => {
            let b: [u8; 32] = hex::decode(s.trim())
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| std::io::Error::other("workspace.key is malformed"))?;
            let k = SigningKey::from_bytes(&b);
            if k.verifying_key() != verify_key {
                return Err(std::io::Error::other(
                    "workspace.key does not match the pinned verify key",
                ));
            }
            Some(k)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let signed = SignedRoster::from_bytes(&std::fs::read(dir.join("roster.bin"))?)
        .map_err(|e| std::io::Error::other(format!("roster.bin: {e}")))?;
    let roster = signed
        .verify_for(&verify_key, &meta.id)
        .map_err(|e| std::io::Error::other(format!("roster.bin: {e}")))?;
    let grants: BTreeMap<UserId, Grant> = read_json(&dir.join("grants.json"))?;
    let mail: Vec<MailRec> = read_json(&dir.join("mail.json"))?;
    let tasks: Vec<TaskRec> = read_json(&dir.join("tasks.json"))?;
    let inbox: Vec<InboxItem> = read_json(&dir.join("inbox.json"))?;
    let mut sessions: Vec<SessionRec> = read_json(&dir.join("sessions.json"))?;
    let invites: Vec<InviteRecord> = read_json(&dir.join("invites.json"))?;
    let mut changed = false;
    for s in &mut sessions {
        if s.info.status != SessionStatus::Exited {
            s.info.status = SessionStatus::Exited;
            changed = true;
        }
    }
    Ok((
        Ws {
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
        },
        changed,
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

/// `config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeConfig {
    /// This machine's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    /// The relay origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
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
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use smurg_proto::roster::{Machine, Member, MemberRole};
    use smurg_proto::types::SessionKind;

    #[test]
    fn sessions_are_marked_exited_on_load() {
        let d = tempfile::tempdir().unwrap();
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
            folder: d.path().to_path_buf(),
            created_at: 0,
            verify_key: hex::encode(key.verifying_key().to_bytes()),
            relay: None,
        };
        std::fs::write(d.path().join("workspace.json"), json_bytes(&meta)).unwrap();
        std::fs::write(d.path().join("roster.bin"), signed.to_bytes().unwrap()).unwrap();
        let rec = SessionRec {
            info: SessionInfo {
                id: SessionId::from_random_bytes([1; 8]),
                name: "claude-1".into(),
                machine: mid,
                kind: SessionKind::Claude,
                status: SessionStatus::Working,
                title: None,
                folder: "w".into(),
                branch: None,
                created_at: 1,
                cols: 80,
                rows: 24,
            },
            cwd: d.path().to_path_buf(),
            task: None,
        };
        std::fs::write(d.path().join("sessions.json"), json_bytes(&vec![rec])).unwrap();
        let (ws, changed) = load_workspace(d.path()).unwrap();
        assert!(changed);
        assert!(ws.key.is_none());
        assert_eq!(ws.sessions[0].info.status, SessionStatus::Exited);
        assert_eq!(ws.roster.version, 1);
        // a tampered roster is refused
        let mut bad = signed.clone();
        bad.signature[0] ^= 1;
        std::fs::write(d.path().join("roster.bin"), bad.to_bytes().unwrap()).unwrap();
        assert!(load_workspace(d.path()).is_err());
    }
}
