//! Machine-to-machine messages, carried inside the Noise channel (sections 4, 6, 10).
//!
//! Every message on a channel is one [`PeerMsg`], encoded with [`PeerMsg::encode`] (MessagePack with
//! named fields) and framed by [`crate::noise::Channel`].
//!
//! - On an `XX` channel the first message from both sides is [`PeerMsg::Hello`]; then requests,
//!   responses and events.
//! - On an `XXpsk3` (join) channel the owner's machine commits nothing before the joiner confirms:
//!   1. the joiner sends [`PeerMsg::Join`];
//!   2. the owner checks it and answers [`PeerMsg::JoinOffer`] (the workspace verify key and the
//!      roster as it is now, nothing added) or [`PeerMsg::JoinRefused`];
//!   3. the joiner checks the offer ([`JoinOffer::check`]: the key fingerprint against the link, the
//!      roster's signature and workspace, the answering machine being the owner's) and answers
//!      [`PeerMsg::JoinConfirm`], or [`PeerMsg::JoinDecline`] when a check fails, after which the
//!      owner drops the attempt with nothing changed;
//!   4. only on the confirmation does the owner commit (spend an invite use and sign a roster with
//!      the new machine, or make the inbox item of a machine that waits for approval) and answer
//!      [`PeerMsg::JoinAccepted`], [`PeerMsg::JoinPending`] or [`PeerMsg::JoinRefused`];
//!   5. the joiner checks [`JoinAccepted::check`] and that the roster lists its own machine.
//!
//!   A channel that closes, or a confirmation that does not come within the owner's wait, commits
//!   nothing. Then the channel closes and the joiner connects again with `XX`.
//!
//! The receiver checks every [`PeerReq`] against the grant of the caller's member first
//! ([`PeerReq::capability`]); a refusal is [`PeerError`] with [`ErrorCode::Forbidden`].

use crate::error::{Error, ErrorCode, Result};
use crate::ids::{InviteId, SessionId, WorkspaceId};
use crate::invite::Invite;
use crate::roster::{Roster, SignedRoster};
use crate::types::{
    AgentKind, Capability, FileEntry, FileRef, GrantView, Mail, Presence, SessionInfo, SessionKind, TaskSpec,
    TaskState, TaskUpdate, WorktreeInfo,
};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

/// The protocol number (section 6). Unequal numbers close the channel.
pub const PROTOCOL: u32 = 8;

/// The largest file a `FilesRead`/`FilesWrite` carries: 4 MiB.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// The first message on an `XX` channel, from both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// [`PROTOCOL`].
    pub protocol: u32,
    /// The sender's roster; the receiver takes it when it verifies and is newer.
    pub roster: SignedRoster,
    /// The grant the receiver's member has on the sender's machine.
    pub grants_for_you: GrantView,
    /// What the sender's smurg can do beyond the protocol ([`FEATURES`]); unknown strings are
    /// ignored, and a hello without the field (smurg 0.8.3) reads as none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// The features this smurg names in its [`Hello`]. `task_to_agent`: it takes a task for a running
/// agent ([`TaskSpec::to_agent`]). `agents`: it starts the agent [`PeerReq::StartSession`] names.
/// `transcript`: it serves the conversations of its registered sessions and takes prompts for them
/// ([`PeerReq::Transcript`], [`PeerReq::Prompt`], [`PeerReq::PromptDrop`]). `close_session`: it ends
/// or removes one of its sessions for another machine ([`PeerReq::CloseSession`]). `leave`: the
/// workspace owner's machine takes a machine that leaves out of the roster ([`PeerReq::Leave`]).
pub const FEATURES: &[&str] = &[
    FEATURE_TASK_TO_AGENT,
    FEATURE_AGENTS,
    FEATURE_TRANSCRIPT,
    FEATURE_CLOSE_SESSION,
    FEATURE_LEAVE,
];

/// The feature of a machine that takes a task for a running agent.
pub const FEATURE_TASK_TO_AGENT: &str = "task_to_agent";

/// The feature of a machine that starts other agents than Claude Code (section 7b): it reads
/// `agent` of [`PeerReq::StartSession`]. A machine without it ignores that field and would start a
/// Claude Code.
pub const FEATURE_AGENTS: &str = "agents";

/// The feature of a machine that serves the conversations of its registered sessions to the members
/// of a workspace and takes their prompts (section 7a, smurg 0.9.3). A machine without it cannot
/// decode those requests (the channel would close), so it is never sent one.
pub const FEATURE_TRANSCRIPT: &str = "transcript";

/// The feature of a machine that ends a session, takes a registered one off its list or removes an
/// ended one from it for another machine ([`PeerReq::CloseSession`], smurg 0.9.5). A machine without
/// it could not read the request (the channel would close), so it is never sent one.
pub const FEATURE_CLOSE_SESSION: &str = "close_session";

/// The feature of a machine that, holding the workspace key, takes a machine that leaves the
/// workspace out of the roster ([`PeerReq::Leave`], smurg 0.9.5). Never sent to a machine without it.
pub const FEATURE_LEAVE: &str = "leave";

impl Hello {
    /// A hello with this crate's protocol number and [`FEATURES`].
    pub fn new(roster: SignedRoster, grants_for_you: GrantView) -> Self {
        Hello {
            protocol: PROTOCOL,
            roster,
            grants_for_you,
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
        }
    }

    /// Fails with [`Error::ProtocolMismatch`] when the peer speaks another protocol.
    pub fn check_protocol(&self) -> Result<()> {
        if self.protocol == PROTOCOL {
            Ok(())
        } else {
            Err(Error::ProtocolMismatch {
                ours: PROTOCOL,
                theirs: self.protocol,
            })
        }
    }
}

/// The joiner's first message on an `XXpsk3` channel (section 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    /// [`Invite::invite_id`].
    pub invite_id: InviteId,
    /// An identity token for the workspace with `mk` = the joiner's machine id.
    pub identity_token: String,
    /// The name the joiner's machine wants in the roster.
    pub machine_name: String,
}

/// The owner's first answer to a valid [`JoinRequest`]: what the joiner checks before the owner's
/// machine commits anything. Nothing was added to the roster yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinOffer {
    /// The workspace verify key (Ed25519, 32 bytes).
    #[serde(with = "serde_bytes")]
    pub verify_key: [u8; 32],
    /// The roster as it is now (without the joiner's machine), signed with that key.
    pub roster: SignedRoster,
}

impl JoinOffer {
    /// The joiner's checks before it confirms: the fingerprint of `verify_key` equals the invite's
    /// `k`, the roster verifies with that key and is for the invite's workspace, and `owner_key` (the
    /// static key of the machine that answered) is a machine of the roster's owner. Returns the key
    /// and the roster.
    pub fn check(&self, invite: &Invite, owner_key: &[u8; 32]) -> Result<(VerifyingKey, Roster)> {
        let key = VerifyingKey::from_bytes(&self.verify_key)
            .map_err(|_| Error::BadSignature("bad workspace verify key".into()))?;
        if !invite.matches_key(&key) {
            return Err(Error::InvalidInvite(
                "the workspace key does not match the invite".into(),
            ));
        }
        let roster = self.roster.verify_for(&key, &invite.workspace_id)?;
        let owner_ok = roster
            .machine_by_key(owner_key)
            .zip(roster.owner())
            .is_some_and(|(m, o)| m.user_id == o.user_id);
        if !owner_ok {
            return Err(Error::InvalidInvite(
                "the machine that answered is not the owner's".into(),
            ));
        }
        Ok((key, roster))
    }
}

/// The owner's last answer on a join channel, after the joiner's [`PeerMsg::JoinConfirm`]: the
/// machine is in the roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinAccepted {
    /// The workspace verify key (Ed25519, 32 bytes).
    #[serde(with = "serde_bytes")]
    pub verify_key: [u8; 32],
    /// The new roster that lists the joiner's machine.
    pub roster: SignedRoster,
}

impl JoinAccepted {
    /// The joiner's checks: the fingerprint of `verify_key` equals the invite's `k`, the roster verifies
    /// with that key and is for the invite's workspace. Returns the key to pin and the roster.
    pub fn check(&self, invite: &Invite) -> Result<(VerifyingKey, Roster)> {
        let key = VerifyingKey::from_bytes(&self.verify_key)
            .map_err(|_| Error::BadSignature("bad workspace verify key".into()))?;
        if !invite.matches_key(&key) {
            return Err(Error::InvalidInvite(
                "the workspace key does not match the invite".into(),
            ));
        }
        let roster = self.roster.verify_for(&key, &invite.workspace_id)?;
        Ok((key, roster))
    }
}

/// One message on a channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerMsg {
    /// The first message of an `XX` channel.
    Hello(Hello),
    /// A request; answered by a [`PeerMsg::Res`] with the same id.
    Req {
        /// Chosen by the sender, unique per channel and direction.
        id: u64,
        /// The request.
        body: PeerReq,
    },
    /// The response to a request.
    Res {
        /// The request's id.
        id: u64,
        /// The result.
        result: std::result::Result<PeerRes, PeerError>,
    },
    /// An event (not answered).
    Ev(PeerEvent),
    /// Join channel: the joiner's request.
    Join(JoinRequest),
    /// Join channel: the owner would accept the request; the joiner checks it before anything is
    /// committed.
    JoinOffer(JoinOffer),
    /// Join channel: the joiner checked the [`PeerMsg::JoinOffer`] and wants to join. Only now does
    /// the owner's machine spend an invite use, sign a roster or make an inbox item.
    JoinConfirm,
    /// Join channel: the joiner's check of the offer failed (the text says which, for the owner's
    /// log); the owner drops the attempt with nothing changed.
    JoinDecline(String),
    /// Join channel: the owner accepts (after [`PeerMsg::JoinConfirm`]).
    JoinAccepted(JoinAccepted),
    /// Join channel: the owner refuses (bad token, unknown or used-up invite, ...).
    JoinRefused(PeerError),
    /// Join channel: the request is valid but adds a machine to an account that is already a member
    /// (or the owner's own): after [`PeerMsg::JoinConfirm`] it waits for the owner's approval in the
    /// owner's inbox. The joiner closes the channel and sends the same request again later; the text
    /// is for people.
    JoinPending(String),
}

impl PeerMsg {
    /// MessagePack with named fields.
    pub fn encode(&self) -> Result<Vec<u8>> {
        rmp_serde::to_vec_named(self).map_err(Error::encode)
    }

    /// Parses [`PeerMsg::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        rmp_serde::from_slice(bytes).map_err(Error::decode)
    }
}

/// An error answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct PeerError {
    /// The code; [`ErrorCode::Forbidden`] when the grant does not allow the request.
    pub code: ErrorCode,
    /// A human-readable message.
    pub message: String,
}

impl PeerError {
    /// An error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        PeerError {
            code,
            message: message.into(),
        }
    }

    /// The refusal for a request the grant does not allow.
    pub fn forbidden(message: impl Into<String>) -> Self {
        PeerError::new(ErrorCode::Forbidden, message)
    }
}

impl From<Error> for PeerError {
    fn from(e: Error) -> Self {
        PeerError {
            code: e.code(),
            message: e.to_string(),
        }
    }
}

/// A request to another machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerReq {
    /// The machine's sessions. → [`PeerRes::Sessions`]
    ListSessions,
    /// Watch a terminal. → [`PeerRes::Attached`], then [`PeerEvent::Output`] events.
    Attach {
        /// The session.
        session: SessionId,
        /// The offset the caller already has; the answer is the tail since then if still kept.
        have_offset: Option<u64>,
    },
    /// Stop watching. → [`PeerRes::Ok`]
    Detach {
        /// The session.
        session: SessionId,
    },
    /// Type into a terminal (`agent` role). → [`PeerRes::Ok`]
    Input {
        /// The session.
        session: SessionId,
        /// The bytes to write to the PTY.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// Start a session (`agent` role). → [`PeerRes::Session`]
    StartSession {
        /// An agent or a shell.
        kind: SessionKind,
        /// The agent of kind `claude` (section 7b); left out, the machine's default agent. Sent only to
        /// a machine with [`FEATURE_AGENTS`] when it is not Claude Code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentKind>,
        /// A worktree name; `None` for the workspace folder.
        cwd_worktree: Option<String>,
        /// The title.
        title: Option<String>,
        /// The session name; the daemon makes one (`claude-1`) when `None`.
        name: Option<String>,
    },
    /// Deliver a mail. → [`PeerRes::MailAccepted`] (the receiver's acknowledgement; the sender's
    /// outbox resends until it gets one).
    Mail(Mail),
    /// Offer a task. → [`PeerRes::Task`] (`running`, `held` or `refused`).
    TaskOffer(TaskSpec),
    /// A task's state changed (from the machine that runs it to the requester). → [`PeerRes::Ok`]
    TaskUpdate(TaskUpdate),
    /// List a directory. → [`PeerRes::Files`]
    FilesList {
        /// The directory (`path: ""` for the folder itself).
        dir: FileRef,
        /// List the whole tree under it.
        recursive: bool,
    },
    /// Read a file (`viewer`). → [`PeerRes::FileData`]
    FilesRead {
        /// The file.
        file: FileRef,
    },
    /// Write a file (`editor`). → [`PeerRes::FileWritten`]
    FilesWrite {
        /// The file.
        file: FileRef,
        /// The content, at most [`MAX_FILE_BYTES`].
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
        /// When set, refuse with `conflict` if the file's `modified` differs.
        if_modified: Option<u64>,
    },
    /// Create a file or a directory (`editor`). → [`PeerRes::Ok`]
    FilesCreate {
        /// The new path.
        file: FileRef,
        /// A directory rather than an empty file.
        dir: bool,
    },
    /// Rename (`editor`), within one folder. → [`PeerRes::Ok`]
    FilesRename {
        /// The current path.
        from: FileRef,
        /// The new path (same worktree).
        to: String,
    },
    /// Delete a file or an empty directory (`editor`). → [`PeerRes::Ok`]
    FilesDelete {
        /// The path.
        file: FileRef,
    },
    /// Open the shared document of a text file. → [`PeerRes::DocOpened`]
    DocOpen {
        /// The file.
        file: FileRef,
    },
    /// A y-protocols sync message (step 1 or 2). → [`PeerRes::DocSync`] (the answer message, if any)
    DocSync {
        /// The file.
        file: FileRef,
        /// The y-protocols sync message bytes.
        #[serde(with = "serde_bytes")]
        message: Vec<u8>,
    },
    /// A Yjs update (`editor`). → [`PeerRes::Ok`]
    DocUpdate {
        /// The file.
        file: FileRef,
        /// The Yjs update bytes.
        #[serde(with = "serde_bytes")]
        update: Vec<u8>,
    },
    /// Close the document. → [`PeerRes::Ok`]
    DocClose {
        /// The file.
        file: FileRef,
    },
    /// A y-protocols awareness update (cursors). → [`PeerRes::Ok`]
    DocAwareness {
        /// The file.
        file: FileRef,
        /// The awareness update bytes.
        #[serde(with = "serde_bytes")]
        update: Vec<u8>,
    },
    /// The worktrees. → [`PeerRes::Worktrees`]
    WorktreeList,
    /// Create a worktree (`agent` role). → [`PeerRes::Worktree`]
    WorktreeCreate {
        /// The name.
        name: String,
    },
    /// Remove a worktree (`agent` role); refuses when dirty unless `force`. → [`PeerRes::Ok`]
    WorktreeRemove {
        /// The name.
        name: String,
        /// Remove even with uncommitted changes.
        force: bool,
    },
    /// What a registered session of the workspace said and did (`viewer` role, and the machine's
    /// `share_conversations` on unless the caller is its owner). Only to a machine with
    /// [`FEATURE_TRANSCRIPT`]. → [`PeerRes::Transcript`]
    Transcript {
        /// The session.
        session: SessionId,
        /// Where the caller's last answer ended.
        after: Option<crate::local::TranscriptCursor>,
    },
    /// Write a prompt to a registered session (`agent` role, and `share_conversations` on unless the
    /// caller is its owner). → [`PeerRes::Prompts`]
    Prompt {
        /// The session.
        session: SessionId,
        /// The prompt, at most [`crate::local::PROMPT_MAX_BYTES`].
        text: String,
    },
    /// Take back a prompt that still waits: only its writer, or the machine's owner (`viewer` role).
    /// → [`PeerRes::Prompts`]
    PromptDrop {
        /// The session.
        session: SessionId,
        /// The prompt ([`crate::local::AppPrompt::id`]).
        id: u64,
    },
    /// End a session smurg started, take a registered session off the list (its agent keeps running
    /// in its person's terminal), or remove an ended session from the list (`agent` role, like
    /// typing). Only to a machine with [`FEATURE_CLOSE_SESSION`]. → [`PeerRes::Closed`]
    CloseSession {
        /// The session.
        session: SessionId,
    },
    /// The calling machine leaves the workspace: the machine that holds the workspace key signs a
    /// roster without it (its key is not remembered as removed, so it may join again with an invite).
    /// A machine asks this only for itself: the request names nobody, the channel says who asks. Only
    /// to a machine with [`FEATURE_LEAVE`]. → [`PeerRes::Ok`]
    Leave,
}

impl PeerReq {
    /// The capability the caller's grant must have. Mail and task offers return `None`: they are not
    /// refused but delivered or held by [`crate::types::Grant::mail_delivery`] /
    /// [`crate::types::Grant::task_delivery`]. `TaskUpdate` also returns `None`; the receiver accepts it
    /// only from the machine the task was offered to.
    pub fn capability(&self) -> Option<Capability> {
        Some(match self {
            PeerReq::ListSessions => Capability::ListSessions,
            PeerReq::Attach { .. }
            | PeerReq::Detach { .. }
            | PeerReq::Transcript { .. }
            | PeerReq::PromptDrop { .. } => Capability::Watch,
            // Ending a session is what typing `exit` into it does: the same role.
            PeerReq::Input { .. } | PeerReq::Prompt { .. } | PeerReq::CloseSession { .. } => Capability::Type,
            PeerReq::StartSession { .. } => Capability::StartSession,
            // A machine of the roster leaves for itself only: no grant of this machine is involved.
            PeerReq::Mail(_) | PeerReq::TaskOffer(_) | PeerReq::TaskUpdate(_) | PeerReq::Leave => {
                return None;
            }
            PeerReq::FilesList { .. }
            | PeerReq::FilesRead { .. }
            | PeerReq::DocOpen { .. }
            | PeerReq::DocSync { .. }
            | PeerReq::DocClose { .. }
            | PeerReq::DocAwareness { .. } => Capability::ReadFiles,
            PeerReq::FilesWrite { .. }
            | PeerReq::FilesCreate { .. }
            | PeerReq::FilesRename { .. }
            | PeerReq::FilesDelete { .. }
            | PeerReq::DocUpdate { .. } => Capability::EditFiles,
            PeerReq::WorktreeList => Capability::ListWorktrees,
            PeerReq::WorktreeCreate { .. } => Capability::CreateWorktree,
            PeerReq::WorktreeRemove { .. } => Capability::RemoveWorktree,
        })
    }
}

/// What `Attach` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachData {
    /// The screen as escape sequences; output continues at `next_offset`.
    Snapshot {
        /// The screen.
        #[serde(with = "serde_bytes")]
        screen: Vec<u8>,
        /// The offset of the next output byte.
        next_offset: u64,
        /// Terminal columns.
        cols: u16,
        /// Terminal rows.
        rows: u16,
    },
    /// The raw bytes since `have_offset`.
    Tail {
        /// The offset of the first byte of `data` (= `have_offset`).
        from_offset: u64,
        /// The bytes.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
}

/// A successful answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerRes {
    /// Done, nothing to return.
    Ok,
    /// `ListSessions`.
    Sessions(Vec<SessionInfo>),
    /// `Attach`.
    Attached(AttachData),
    /// `StartSession`.
    Session(SessionInfo),
    /// `Mail`: stored once (also on a resend); `held` when it waits in the owner's inbox.
    MailAccepted {
        /// The mail waits for the owner's allow.
        held: bool,
    },
    /// `TaskOffer`: the state on the receiving machine (`running`, `held` or `refused`) and the session.
    Task(TaskUpdate),
    /// `FilesList`.
    Files(Vec<FileEntry>),
    /// `FilesRead`.
    FileData {
        /// The content.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
        /// Last change, ms since the epoch.
        modified: u64,
        /// Not a text file the shared editor opens (a NUL byte in the first 8000 bytes, or not UTF-8).
        #[serde(default)]
        binary: bool,
    },
    /// `FilesWrite`.
    FileWritten {
        /// The new last-change time.
        modified: u64,
    },
    /// `DocOpen`: the document state as one Yjs update.
    DocOpened {
        /// The Yjs update (the whole state).
        #[serde(with = "serde_bytes")]
        state: Vec<u8>,
        /// The caller may edit (its member has the `editor` role or more here, as of this open).
        #[serde(default)]
        writable: bool,
    },
    /// `DocSync`: the answer sync message, if any.
    DocSync {
        /// A y-protocols sync message.
        #[serde(with = "serde_bytes")]
        message: Option<Vec<u8>>,
    },
    /// `WorktreeList`.
    Worktrees(Vec<WorktreeInfo>),
    /// `WorktreeCreate`.
    Worktree(WorktreeInfo),
    /// `Transcript`: at most [`crate::local::TRANSCRIPT_ITEMS_MAX`] items and about 256 KiB of text,
    /// with at most [`crate::local::PROMPT_KEEP`] prompts of at most 16 KiB: far below one message
    /// on a channel (6 MiB).
    Transcript(crate::local::SessionTranscriptResult),
    /// `Prompt` and `PromptDrop`: the session's prompts now.
    Prompts(crate::local::SessionPromptResult),
    /// `CloseSession`: what was done.
    Closed(crate::local::CloseOutcome),
}

/// An event from a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerEvent {
    /// The machine's sessions changed (the whole list).
    Sessions(Vec<SessionInfo>),
    /// Terminal output for an attached session.
    Output {
        /// The session.
        session: SessionId,
        /// The offset of the first byte.
        offset: u64,
        /// The bytes.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// A newer roster.
    Roster(SignedRoster),
    /// The grant the receiver's member has here changed.
    Grants(GrantView),
    /// Who looks at what on the sending machine.
    Presence(Vec<Presence>),
    /// A Yjs update to an open document.
    DocUpdate {
        /// The file.
        file: FileRef,
        /// The update.
        #[serde(with = "serde_bytes")]
        update: Vec<u8>,
    },
    /// An awareness update to an open document.
    DocAwareness {
        /// The file.
        file: FileRef,
        /// The awareness update.
        #[serde(with = "serde_bytes")]
        update: Vec<u8>,
    },
    /// The document was closed on the sending machine (its file was deleted, or the receiver was too
    /// slow and was dropped from it): forget it, open it again to go on.
    DocClosed {
        /// The file.
        file: FileRef,
    },
    /// The file of an open document changed on disk while it had unsaved changes; the document's
    /// text was kept and written over the file.
    DocConflict {
        /// The file.
        file: FileRef,
        /// A message for people.
        message: String,
    },
    /// Writing the file of an open document failed.
    DocSaveFailed {
        /// The file.
        file: FileRef,
        /// A message for people.
        message: String,
    },
    /// The text of an open document is on disk now.
    DocSaved {
        /// The file.
        file: FileRef,
    },
    /// An open document took a change made to its file on disk (the `DocUpdate` with it came first).
    DocReloaded {
        /// The file.
        file: FileRef,
    },
    /// Files changed on disk.
    FilesChanged {
        /// The worktree; `None` for the workspace folder.
        worktree: Option<String>,
        /// The changed paths.
        paths: Vec<String>,
    },
    /// The machine's worktrees changed.
    Worktrees(Vec<WorktreeInfo>),
}

/// The payload of a relay binary frame between two machines (section 6): one kind byte, then the body.
///
/// | Kind | Body |
/// |---|---|
/// | [`Wire::HandshakeStart`] (1) | the first `XX` message; replaces any channel or handshake the receiver has with the sender |
/// | [`Wire::Handshake`] (2) | a later `XX` or `XXpsk3` handshake message |
/// | [`Wire::JoinStart`] (3) | the invite id (16 bytes), then the first `XXpsk3` message |
/// | [`Wire::Record`] (4) | one Noise transport record |
/// | [`Wire::Close`] (5) | empty: the sender dropped the channel or refused the handshake |
/// | [`Wire::Connect`] (6) | empty: the sender (the higher machine id) asks the receiver to start a handshake |
///
/// The invite id travels in clear so the owner's daemon can pick the psk before the handshake; it is a
/// hash of the invite secret and tells nothing about the psk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire<'a> {
    /// The first `XX` handshake message.
    HandshakeStart(&'a [u8]),
    /// A later handshake message.
    Handshake(&'a [u8]),
    /// The first message of a join.
    JoinStart {
        /// The invite the joiner uses.
        invite_id: InviteId,
        /// The Noise message.
        message: &'a [u8],
    },
    /// A transport record.
    Record(&'a [u8]),
    /// The channel is gone.
    Close,
    /// Please start a handshake.
    Connect,
}

impl<'a> Wire<'a> {
    /// The kind byte.
    pub fn kind(&self) -> u8 {
        match self {
            Wire::HandshakeStart(_) => 1,
            Wire::Handshake(_) => 2,
            Wire::JoinStart { .. } => 3,
            Wire::Record(_) => 4,
            Wire::Close => 5,
            Wire::Connect => 6,
        }
    }

    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let body: &[u8] = match self {
            Wire::HandshakeStart(b) | Wire::Handshake(b) | Wire::Record(b) => b,
            Wire::JoinStart { message, .. } => message,
            Wire::Close | Wire::Connect => &[],
        };
        let mut v = Vec::with_capacity(1 + InviteId::LEN + body.len());
        v.push(self.kind());
        if let Wire::JoinStart { invite_id, .. } = self {
            v.extend_from_slice(invite_id.as_bytes());
        }
        v.extend_from_slice(body);
        v
    }

    /// Parses a payload. Unknown kinds, a short join start and a body on `Close`/`Connect` are errors.
    pub fn decode(payload: &'a [u8]) -> Result<Self> {
        let bad = |s: &str| Error::Framing(s.to_string());
        let (&kind, body) = payload.split_first().ok_or_else(|| bad("empty frame"))?;
        Ok(match kind {
            1 => Wire::HandshakeStart(body),
            2 => Wire::Handshake(body),
            3 => {
                if body.len() < InviteId::LEN {
                    return Err(bad("join start without an invite id"));
                }
                let (id, message) = body.split_at(InviteId::LEN);
                let mut a = [0u8; InviteId::LEN];
                a.copy_from_slice(id);
                Wire::JoinStart {
                    invite_id: InviteId::from_bytes(a),
                    message,
                }
            }
            4 => Wire::Record(body),
            5 if body.is_empty() => Wire::Close,
            6 if body.is_empty() => Wire::Connect,
            _ => return Err(bad("unknown frame kind")),
        })
    }
}

/// The workspace a channel is for, used in the Noise prologue (`"smurg/8" ‖ workspaceId`).
pub fn prologue(workspace: &WorkspaceId) -> Vec<u8> {
    let mut p = b"smurg/8".to_vec();
    p.extend_from_slice(workspace.to_string().as_bytes());
    p
}

/// True when a task state is one a `TaskOffer` may answer with.
pub fn is_offer_answer(state: TaskState) -> bool {
    matches!(state, TaskState::Running | TaskState::Held | TaskState::Refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{MachineId, MailId, TaskId, UserId};
    use crate::roster::{Machine, Member, MemberRole};
    use crate::types::{Address, Grant, MailKind, Role, WorktreeSpec};
    use ed25519_dalek::SigningKey;

    fn signed() -> (SigningKey, SignedRoster, WorkspaceId) {
        let key = SigningKey::from_bytes(&[1; 32]);
        let ws = WorkspaceId::from_random_bytes([2; 16]);
        let r = Roster::new_workspace(
            ws,
            "t",
            Member {
                user_id: UserId::new("u1").unwrap(),
                name: "Ian".into(),
                email: "i@e".into(),
                role: MemberRole::Owner,
            },
            Machine {
                machine_id: MachineId::from_noise_key(&[5; 32]),
                user_id: UserId::new("u1").unwrap(),
                name: "m1".into(),
                noise_key: [5; 32],
                added_at: 0,
            },
            0,
        );
        (key.clone(), SignedRoster::sign(&r, &key).unwrap(), ws)
    }

    fn round_trip(m: PeerMsg) {
        let b = m.encode().unwrap();
        assert_eq!(PeerMsg::decode(&b).unwrap(), m);
    }

    #[test]
    fn msgpack_round_trips() {
        let (_, roster, ws) = signed();
        let gv = GrantView {
            machine: MachineId::from_bytes([1; 16]),
            grant: Grant::default(),
            own: false,
            conversations: None,
        };
        round_trip(PeerMsg::Hello(Hello::new(roster.clone(), gv)));
        let s = SessionId::from_random_bytes([3; 8]);
        round_trip(PeerMsg::Req {
            id: 1,
            body: PeerReq::ListSessions,
        });
        round_trip(PeerMsg::Req {
            id: 2,
            body: PeerReq::Attach {
                session: s,
                have_offset: Some(10),
            },
        });
        round_trip(PeerMsg::Req {
            id: 3,
            body: PeerReq::Input {
                session: s,
                data: vec![0, 1, 255],
            },
        });
        let mail = Mail {
            id: MailId::derive("s", "1"),
            workspace: ws,
            from: "m1/api".parse().unwrap(),
            from_user: UserId::new("u1").unwrap(),
            to: "@Ann".parse().unwrap(),
            kind: MailKind::Question,
            subject: "hi".into(),
            body: "body".into(),
            reply_to: None,
            thread: None,
            task: None,
            created_at: 1,
            for_member: true,
        };
        round_trip(PeerMsg::Req {
            id: 4,
            body: PeerReq::Mail(mail),
        });
        let spec = TaskSpec {
            id: TaskId::derive("s", "2"),
            workspace: ws,
            from: "m1/api".parse().unwrap(),
            from_user: UserId::new("u1").unwrap(),
            title: "t".into(),
            spec: "do it".into(),
            worktree: WorktreeSpec::New("fix".into()),
            created_at: 1,
            depth: 1,
            owner_chain: true,
            to_agent: Some(crate::types::TaskAgent {
                name: "web".into(),
                session: s,
            }),
        };
        round_trip(PeerMsg::Req {
            id: 5,
            body: PeerReq::TaskOffer(spec),
        });
        let file = FileRef {
            worktree: Some("fix".into()),
            path: "src/a.rs".into(),
        };
        round_trip(PeerMsg::Req {
            id: 6,
            body: PeerReq::FilesWrite {
                file: file.clone(),
                data: b"x".to_vec(),
                if_modified: None,
            },
        });
        round_trip(PeerMsg::Req {
            id: 7,
            body: PeerReq::DocSync {
                file: file.clone(),
                message: vec![0, 0, 1],
            },
        });
        round_trip(PeerMsg::Res {
            id: 2,
            result: Ok(PeerRes::Attached(AttachData::Snapshot {
                screen: b"\x1b[H".to_vec(),
                next_offset: 9,
                cols: 80,
                rows: 24,
            })),
        });
        round_trip(PeerMsg::Res {
            id: 7,
            result: Ok(PeerRes::DocSync { message: None }),
        });
        round_trip(PeerMsg::Res {
            id: 8,
            result: Err(PeerError::forbidden("viewer")),
        });
        round_trip(PeerMsg::Ev(PeerEvent::Output {
            session: s,
            offset: 5,
            data: vec![1; 100],
        }));
        round_trip(PeerMsg::Ev(PeerEvent::Roster(roster.clone())));
        round_trip(PeerMsg::Res {
            id: 9,
            result: Ok(PeerRes::DocOpened {
                state: vec![0, 0],
                writable: true,
            }),
        });
        round_trip(PeerMsg::Res {
            id: 10,
            result: Ok(PeerRes::FileData {
                data: vec![0, 1],
                modified: 5,
                binary: true,
            }),
        });
        round_trip(PeerMsg::Ev(PeerEvent::DocClosed { file: file.clone() }));
        round_trip(PeerMsg::Ev(PeerEvent::DocConflict {
            file: file.clone(),
            message: "both changed".into(),
        }));
        round_trip(PeerMsg::Ev(PeerEvent::DocSaveFailed {
            file: file.clone(),
            message: "disk full".into(),
        }));
        round_trip(PeerMsg::Ev(PeerEvent::DocSaved { file: file.clone() }));
        round_trip(PeerMsg::Ev(PeerEvent::DocReloaded { file: file.clone() }));
        round_trip(PeerMsg::Ev(PeerEvent::FilesChanged {
            worktree: None,
            paths: vec!["a".into()],
        }));
        round_trip(PeerMsg::Join(JoinRequest {
            invite_id: InviteId::from_bytes([1; 16]),
            identity_token: "a.b.c".into(),
            machine_name: "ann-pc".into(),
        }));
        round_trip(PeerMsg::JoinAccepted(JoinAccepted {
            verify_key: [1; 32],
            roster,
        }));
        round_trip(PeerMsg::JoinOffer(JoinOffer {
            verify_key: [2; 32],
            roster: signed().1,
        }));
        round_trip(PeerMsg::JoinConfirm);
        round_trip(PeerMsg::JoinDecline("wrong key".into()));
        round_trip(PeerMsg::JoinPending("waiting".into()));
        round_trip(PeerMsg::JoinRefused(PeerError::new(
            ErrorCode::InvalidInvite,
            "used up",
        )));
        assert!(PeerMsg::decode(&[0xc1]).is_err());
    }

    #[test]
    fn bytes_are_msgpack_bin() {
        // `data` is a MessagePack bin, not an array of integers: 1000 bytes cost ~1000 bytes.
        let m = PeerMsg::Ev(PeerEvent::Output {
            session: SessionId::from_random_bytes([0; 8]),
            offset: 0,
            data: vec![200; 1000],
        });
        assert!(m.encode().unwrap().len() < 1100);
    }

    #[test]
    fn hello_protocol_and_join_check() {
        let (key, roster, ws) = signed();
        let gv = GrantView {
            machine: MachineId::from_bytes([1; 16]),
            grant: Grant::default(),
            own: false,
            conversations: None,
        };
        let mut h = Hello::new(roster.clone(), gv);
        assert!(h.check_protocol().is_ok());
        h.protocol = 7;
        assert!(matches!(
            h.check_protocol(),
            Err(Error::ProtocolMismatch { ours: 8, theirs: 7 })
        ));

        let invite = Invite::new("https://r.example", ws, &key.verifying_key(), [3; 32]).unwrap();
        let ok = JoinAccepted {
            verify_key: key.verifying_key().to_bytes(),
            roster: roster.clone(),
        };
        let (vk, r) = ok.check(&invite).unwrap();
        assert_eq!(vk, key.verifying_key());
        assert_eq!(r.workspace_id, ws);
        let other = SigningKey::from_bytes(&[9; 32]);
        let wrong_key = JoinAccepted {
            verify_key: other.verifying_key().to_bytes(),
            roster,
        };
        assert!(wrong_key.check(&invite).is_err());
        let other_ws = Invite::new(
            "https://r.example",
            WorkspaceId::from_random_bytes([7; 16]),
            &key.verifying_key(),
            [3; 32],
        )
        .unwrap();
        assert!(ok.check(&other_ws).is_err());

        // The offer: the same key and roster checks, and the answering machine is the owner's.
        let offer = JoinOffer {
            verify_key: key.verifying_key().to_bytes(),
            roster: ok.roster.clone(),
        };
        assert!(offer.check(&invite, &[5; 32]).is_ok());
        assert!(offer.check(&invite, &[6; 32]).is_err());
        assert!(offer.check(&other_ws, &[5; 32]).is_err());
        let wrong_offer = JoinOffer {
            verify_key: other.verifying_key().to_bytes(),
            roster: SignedRoster::sign(&ok.roster.verify(&key.verifying_key()).unwrap(), &other).unwrap(),
        };
        assert!(wrong_offer.check(&invite, &[5; 32]).is_err());
    }

    #[test]
    fn wire_frames() {
        let id = InviteId::from_bytes([7; 16]);
        for w in [
            Wire::HandshakeStart(b"abc"),
            Wire::Handshake(b""),
            Wire::JoinStart {
                invite_id: id,
                message: b"m1",
            },
            Wire::Record(&[1, 2, 3]),
            Wire::Close,
            Wire::Connect,
        ] {
            let b = w.encode();
            assert_eq!(Wire::decode(&b).unwrap(), w);
        }
        assert!(Wire::decode(&[]).is_err());
        assert!(Wire::decode(&[9, 1]).is_err());
        assert!(Wire::decode(&[3, 1, 2]).is_err());
        assert!(Wire::decode(&[5, 0]).is_err());
    }

    #[test]
    fn capabilities() {
        let f = FileRef {
            worktree: None,
            path: "a".into(),
        };
        assert_eq!(PeerReq::ListSessions.capability(), Some(Capability::ListSessions));
        assert_eq!(
            PeerReq::FilesRead { file: f.clone() }.capability(),
            Some(Capability::ReadFiles)
        );
        assert_eq!(
            PeerReq::FilesDelete { file: f }.capability(),
            Some(Capability::EditFiles)
        );
        assert_eq!(
            PeerReq::Input {
                session: SessionId::from_random_bytes([0; 8]),
                data: vec![]
            }
            .capability(),
            Some(Capability::Type)
        );
        assert_eq!(
            PeerReq::WorktreeList.capability(),
            Some(Capability::ListWorktrees)
        );
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        assert_eq!(prologue(&ws), format!("smurg/8{ws}").into_bytes());
        assert!(is_offer_answer(TaskState::Held) && !is_offer_answer(TaskState::Done));
        let _ = Address::Person("x".into());
    }

    /// `Mail` as smurg 0.8.3 had it.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct OldMail {
        id: MailId,
        workspace: WorkspaceId,
        from: Address,
        from_user: UserId,
        to: Address,
        kind: MailKind,
        subject: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MailId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<MailId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        created_at: u64,
    }

    #[test]
    fn mail_for_member_is_compatible() {
        let ws = WorkspaceId::from_random_bytes([2; 16]);
        let new = Mail {
            id: MailId::derive("s", "1"),
            workspace: ws,
            from: "m1/api".parse().unwrap(),
            from_user: UserId::new("u1").unwrap(),
            to: "m2/web".parse().unwrap(),
            kind: MailKind::Status,
            subject: "hi".into(),
            body: "body".into(),
            reply_to: None,
            thread: None,
            task: None,
            created_at: 1,
            for_member: true,
        };
        // A 0.8.3 receiver decodes the new mail and ignores the field.
        let b = rmp_serde::to_vec_named(&new).unwrap();
        let old: OldMail = rmp_serde::from_slice(&b).unwrap();
        assert_eq!(old.subject, "hi");
        // Mail from a 0.8.3 sender reads as not for a member.
        let b = rmp_serde::to_vec_named(&old).unwrap();
        let back: Mail = rmp_serde::from_slice(&b).unwrap();
        assert!(!back.for_member);
        assert_eq!(
            back,
            Mail {
                for_member: false,
                ..new
            }
        );

        // A 0.8.3 daemon's `status` has no `api`: it reads 0.
        let old_status = serde_json::json!({
            "version": "0.8.3",
            "protocol": 8,
            "machine_id": MachineId::from_bytes([1; 16]),
            "machine_name": "box",
            "workspaces": [],
            "pid": 7,
        });
        let st: crate::local::StatusResult = serde_json::from_value(old_status.clone()).unwrap();
        assert_eq!(st.api, 0);
        let mut cur = old_status;
        cur["api"] = crate::local::LOCAL_API.into();
        let st: crate::local::StatusResult = serde_json::from_value(cur).unwrap();
        assert_eq!(st.api, crate::local::LOCAL_API);
        let line = serde_json::to_value(&st).unwrap();
        assert_eq!(line["api"], crate::local::LOCAL_API);

        // A `TaskUpdate` of a 0.8.3 machine says nothing of its worker; a new one says it, and a 0.8.3
        // requester ignores the field.
        let up = TaskUpdate {
            id: TaskId::derive("t", "1"),
            state: crate::types::TaskState::Done,
            session: None,
            result: None,
            updated_at: 1,
            for_member: Some(true),
            cannot_wake: true,
        };
        let b = rmp_serde::to_vec_named(&up).unwrap();
        let mut v: serde_json::Value = rmp_serde::from_slice(&b).unwrap();
        assert_eq!(v["for_member"], true);
        assert_eq!(v["cannot_wake"], true);
        v.as_object_mut().unwrap().remove("for_member").unwrap();
        // An answer without `cannot_wake` (smurg 0.8.3, or an agent that can be woken) reads as one
        // that can be woken.
        v.as_object_mut().unwrap().remove("cannot_wake").unwrap();
        let old: TaskUpdate = rmp_serde::from_slice(&rmp_serde::to_vec_named(&v).unwrap()).unwrap();
        assert_eq!(old.for_member, None);
        assert!(!old.cannot_wake);
    }

    /// `StartSession` as smurg 0.8.7 had it.
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    enum OldStart {
        StartSession {
            kind: SessionKind,
            cwd_worktree: Option<String>,
            title: Option<String>,
            name: Option<String>,
        },
    }

    /// Section 7b: the agent of a started session is a field an older machine passes over, and a
    /// request without it is Claude Code (or the default agent) as before.
    #[test]
    fn start_session_agent_is_compatible() {
        let new = PeerReq::StartSession {
            kind: SessionKind::Claude,
            agent: Some(AgentKind::Codex),
            cwd_worktree: None,
            title: Some("t".into()),
            name: None,
        };
        let b = rmp_serde::to_vec_named(&new).unwrap();
        assert_eq!(rmp_serde::from_slice::<PeerReq>(&b).unwrap(), new);
        let old: OldStart = rmp_serde::from_slice(&b).unwrap();
        assert!(matches!(
            old,
            OldStart::StartSession {
                kind: SessionKind::Claude,
                ..
            }
        ));
        let b = rmp_serde::to_vec_named(&OldStart::StartSession {
            kind: SessionKind::Claude,
            cwd_worktree: None,
            title: None,
            name: Some("x".into()),
        })
        .unwrap();
        assert!(matches!(
            rmp_serde::from_slice::<PeerReq>(&b).unwrap(),
            PeerReq::StartSession { agent: None, .. }
        ));
        assert!(FEATURES.contains(&FEATURE_AGENTS));
    }

    /// Section 7a: the requests for a registered session's conversation and prompts, their answers, and
    /// what they need.
    #[test]
    fn transcript_messages() {
        use crate::local::{
            AppPrompt, PromptAuthor, SessionPromptResult, SessionTranscriptResult, TranscriptCursor,
        };
        let s = SessionId::from_random_bytes([4; 8]);
        let read = PeerReq::Transcript {
            session: s,
            after: Some(TranscriptCursor {
                conversation: "c.jsonl".into(),
                offset: 12,
            }),
        };
        let write = PeerReq::Prompt {
            session: s,
            text: "look at the tests".into(),
        };
        let drop = PeerReq::PromptDrop { session: s, id: 3 };
        // Reading and taking back follow watching (`viewer`); writing follows typing (`agent`).
        assert_eq!(read.capability(), Some(Capability::Watch));
        assert_eq!(drop.capability(), Some(Capability::Watch));
        assert_eq!(write.capability(), Some(Capability::Type));
        for (id, body) in [(1, read), (2, write), (3, drop)] {
            round_trip(PeerMsg::Req { id, body });
        }
        let prompts = vec![
            AppPrompt {
                id: 1,
                text: "mine".into(),
                at_ms: 5,
                delivered_ms: Some(6),
                from: None,
            },
            AppPrompt {
                id: 2,
                text: "theirs".into(),
                at_ms: 7,
                delivered_ms: None,
                from: Some(PromptAuthor {
                    user_id: UserId::new("u2").unwrap(),
                    name: "Bo".into(),
                }),
            },
        ];
        round_trip(PeerMsg::Res {
            id: 1,
            result: Ok(PeerRes::Transcript(SessionTranscriptResult {
                items: vec![],
                cursor: None,
                reset: true,
                more: false,
                earlier: false,
                prompts: prompts.clone(),
                listens: true,
            })),
        });
        round_trip(PeerMsg::Res {
            id: 2,
            result: Ok(PeerRes::Prompts(SessionPromptResult {
                prompts,
                listens: false,
            })),
        });
        assert!(FEATURES.contains(&FEATURE_TRANSCRIPT));
        // A grant view from a machine before the feature says nothing about conversations.
        let gv = GrantView {
            machine: MachineId::from_bytes([1; 16]),
            grant: Grant::default(),
            own: false,
            conversations: Some(false),
        };
        let mut v: serde_json::Value = rmp_serde::from_slice(&rmp_serde::to_vec_named(&gv).unwrap()).unwrap();
        assert_eq!(v["conversations"], false);
        v.as_object_mut().unwrap().remove("conversations");
        let old: GrantView = rmp_serde::from_slice(&rmp_serde::to_vec_named(&v).unwrap()).unwrap();
        assert_eq!(old.conversations, None);
    }

    /// `Hello` as smurg 0.8.3 had it.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct OldHello {
        protocol: u32,
        roster: SignedRoster,
        grants_for_you: GrantView,
    }

    /// `TaskSpec` as smurg 0.8.3 had it.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct OldTaskSpec {
        id: TaskId,
        workspace: WorkspaceId,
        from: Address,
        from_user: UserId,
        title: String,
        spec: String,
        worktree: WorktreeSpec,
        created_at: u64,
        #[serde(default)]
        depth: u8,
    }

    #[test]
    fn new_fields_are_compatible_with_0_8_3() {
        let (_, roster, ws) = signed();
        let gv = GrantView {
            machine: MachineId::from_bytes([1; 16]),
            grant: Grant::default(),
            own: false,
            conversations: None,
        };
        let hello = Hello::new(roster.clone(), gv);
        assert_eq!(
            hello.features,
            vec![
                "task_to_agent".to_string(),
                "agents".to_string(),
                "transcript".to_string(),
                "close_session".to_string(),
                "leave".to_string()
            ]
        );
        // A 0.8.3 machine decodes the new hello and ignores the features.
        let b = rmp_serde::to_vec_named(&hello).unwrap();
        let old: OldHello = rmp_serde::from_slice(&b).unwrap();
        assert_eq!(old.protocol, PROTOCOL);
        // A 0.8.3 hello reads as no features.
        let b = rmp_serde::to_vec_named(&old).unwrap();
        let back: Hello = rmp_serde::from_slice(&b).unwrap();
        assert!(back.features.is_empty());
        assert_eq!(back.roster, roster);
        // Unknown feature strings are kept as strings and ignored by the reader.
        let mut odd = hello.clone();
        odd.features.push("something_later".into());
        let b = rmp_serde::to_vec_named(&odd).unwrap();
        let back: Hello = rmp_serde::from_slice(&b).unwrap();
        assert_eq!(back.features.len(), FEATURES.len() + 1);

        let spec = TaskSpec {
            id: TaskId::derive("s", "2"),
            workspace: ws,
            from: "m1/api".parse().unwrap(),
            from_user: UserId::new("u1").unwrap(),
            title: "t".into(),
            spec: "do it".into(),
            worktree: WorktreeSpec::Current,
            created_at: 1,
            depth: 2,
            owner_chain: true,
            to_agent: Some(crate::types::TaskAgent {
                name: "web".into(),
                session: SessionId::from_random_bytes([3; 8]),
            }),
        };
        // new -> old decodes.
        let b = rmp_serde::to_vec_named(&spec).unwrap();
        let old: OldTaskSpec = rmp_serde::from_slice(&b).unwrap();
        assert_eq!((old.title.as_str(), old.depth), ("t", 2));
        // old -> new: no owner chain, no agent.
        let b = rmp_serde::to_vec_named(&old).unwrap();
        let back: TaskSpec = rmp_serde::from_slice(&b).unwrap();
        assert!(!back.owner_chain);
        assert_eq!(back.to_agent, None);
        assert_eq!(
            back,
            TaskSpec {
                owner_chain: false,
                to_agent: None,
                ..spec
            }
        );
    }

    /// Closing a session needs the role that types (a viewer cannot end what it only watches); leaving
    /// needs no grant (a machine leaves for itself). Both are behind their features.
    #[test]
    fn close_and_leave_messages() {
        use crate::local::CloseOutcome;
        let close = PeerReq::CloseSession {
            session: SessionId::from_random_bytes([5; 8]),
        };
        assert_eq!(close.capability(), Some(Capability::Type));
        assert_eq!(PeerReq::Leave.capability(), None);
        assert!(!Role::Viewer.allows(Capability::Type));
        assert!(!Role::Editor.allows(Capability::Type));
        assert!(Role::Agent.allows(Capability::Type));
        round_trip(PeerMsg::Req { id: 1, body: close });
        round_trip(PeerMsg::Req {
            id: 2,
            body: PeerReq::Leave,
        });
        for outcome in [CloseOutcome::Ended, CloseOutcome::Left, CloseOutcome::Removed] {
            round_trip(PeerMsg::Res {
                id: 3,
                result: Ok(PeerRes::Closed(outcome)),
            });
        }
        assert!(FEATURES.contains(&FEATURE_CLOSE_SESSION));
        assert!(FEATURES.contains(&FEATURE_LEAVE));
    }
}
