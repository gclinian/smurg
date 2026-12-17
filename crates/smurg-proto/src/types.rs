//! Shared domain types: sessions, addresses, mail, tasks, grants, the inbox, worktrees and files. They are
//! used both in the peer protocol (MessagePack) and in the local API (JSON); `Option` fields are left out
//! when `None`.

use crate::error::{Error, Result};
use crate::ids::{InboxItemId, MachineId, MailId, SessionId, TaskId, UserId, WorkspaceId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// The largest mail body (section 8): 256 KiB.
pub const MAX_MAIL_BODY: usize = 256 * 1024;
/// The largest mail subject in bytes.
pub const MAX_MAIL_SUBJECT: usize = 1024;
/// The largest task spec in bytes (it becomes the first prompt).
pub const MAX_TASK_SPEC: usize = 256 * 1024;
/// The longest machine, session or worktree name in bytes.
pub const MAX_NAME_LEN: usize = 64;

/// Checks a machine, session or worktree name: 1 to 64 characters of `A-Z a-z 0-9 . _ -`, not starting
/// with `.` or `-`, and not of the form of a session id or a machine id (so an address stays
/// unambiguous).
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !name.starts_with(['.', '-'])
        && !SessionId::is_valid(name)
        && name.parse::<MachineId>().is_err();
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidAddress(format!("bad name {name:?}")))
    }
}

/// The longest mail subject, session title, task title and other one-line text, in characters.
pub const MAX_LINE_CHARS: usize = 200;

/// True for the Unicode bidirectional controls (embeddings, overrides, isolates and the marks), which
/// can make text read differently from what it is.
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// True when `s` is one clean line of at most `max_chars` characters: no C0 or C1 control character
/// (so no newline, tab or `ESC`), no `DEL` and no bidirectional control. Every text another member's
/// machine sends that is later shown (subjects, titles, names, folders, branches) is checked with it.
pub fn is_clean_line(s: &str, max_chars: usize) -> bool {
    s.chars().count() <= max_chars && !s.chars().any(|c| c.is_control() || is_bidi_control(c))
}

/// [`is_clean_line`] as an error naming `what`.
pub fn clean_line(what: &str, s: &str, max_chars: usize) -> Result<()> {
    if s.chars().count() > max_chars {
        return Err(Error::TooLarge(format!("{what} is over {max_chars} characters")));
    }
    if s.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return Err(Error::InvalidAddress(format!(
            "{what} must be one line without control characters"
        )));
    }
    Ok(())
}

/// True when `s` may be a mail body, a task spec or a result: newlines and tabs are kept, every other
/// C0 or C1 control character (`ESC` among them), `DEL` and the bidirectional controls are refused.
pub fn is_clean_text(s: &str) -> bool {
    !s.chars()
        .any(|c| (c.is_control() && c != '\n' && c != '\t') || is_bidi_control(c))
}

/// [`is_clean_text`] as an error naming `what` (`\r` is refused too: use `\n`).
pub fn clean_text(what: &str, s: &str) -> Result<()> {
    if is_clean_text(s) {
        Ok(())
    } else {
        Err(Error::InvalidAddress(format!(
            "{what} has control characters (only newlines and tabs are allowed)"
        )))
    }
}

/// `s` made into one clean line of at most `max_chars` characters (controls become spaces, a longer
/// text ends with `…`): for text smurg itself composes from other text, such as a reply's subject.
pub fn clip_line(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| !is_bidi_control(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut out: String = cleaned.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Checks a member name used in `@name`: 1 to 128 bytes, no control or bidirectional characters, no
/// `/`, no leading or trailing space.
pub fn validate_member_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || c == '/' || is_bidi_control(c));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidAddress(format!("bad member name {name:?}")))
    }
}

/// Checks a path relative to a workspace folder or a worktree: `/`-separated, not absolute, no empty,
/// `.` or `..` components, no `.git` component, no backslash or NUL. The empty string is the folder
/// itself. This is a syntactic pre-check only: the daemon still resolves the path and checks that it
/// stays inside the folder (section 10).
pub fn validate_rel_path(path: &str) -> Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    let bad = || Err(Error::InvalidAddress(format!("bad path {path:?}")));
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return bad();
    }
    for c in path.split('/') {
        if c.is_empty() || c == "." || c == ".." || c.eq_ignore_ascii_case(".git") {
            return bad();
        }
    }
    Ok(())
}

/// What runs in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// An agent. Until smurg 0.9 this was always the Claude Code CLI (`claude`); since 0.9 it is any
    /// agent, and [`SessionInfo::agent`] says which (left out: Claude Code). The wire value stays
    /// `claude`, so an older daemon, peer or app keeps reading it.
    Claude,
    /// The owner's login shell.
    Shell,
}

/// Which coding agent runs in an agent session (section 7b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// The Claude Code CLI (`claude`).
    Claude,
    /// The OpenAI Codex CLI (`codex`).
    Codex,
    /// Google's Antigravity CLI (`agy`).
    Antigravity,
}

/// An agent's name as another smurg wrote it: one this version knows, or anything else.
#[derive(Deserialize)]
#[serde(untagged)]
enum NamedAgent {
    Known(AgentKind),
    Other(serde::de::IgnoredAny),
}

/// Reads an optional agent that another smurg wrote (a session in a list, a machine's default): an
/// agent this version does not know reads as none, so a later smurg that knows more agents does not
/// make its whole answer unreadable. (A request to start or register one is read strictly.)
pub fn agent_if_known<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<AgentKind>, D::Error> {
    Ok(match Option::<NamedAgent>::deserialize(d)? {
        Some(NamedAgent::Known(a)) => Some(a),
        _ => None,
    })
}

/// Reads a list of agents that another smurg wrote, without those this version does not know
/// ([`agent_if_known`]).
pub fn agents_known<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<AgentKind>, D::Error> {
    Ok(Vec::<NamedAgent>::deserialize(d)?
        .into_iter()
        .filter_map(|a| match a {
            NamedAgent::Known(a) => Some(a),
            NamedAgent::Other(_) => None,
        })
        .collect())
}

impl AgentKind {
    /// Every agent, in the order a machine's default agent is looked for.
    pub const ALL: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity];

    /// The wire name: `claude`, `codex`, `antigravity`.
    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "antigravity",
        }
    }

    /// The agent of a wire name.
    pub fn parse(s: &str) -> Option<AgentKind> {
        AgentKind::ALL.into_iter().find(|a| a.as_str() == s)
    }

    /// The name people know it by.
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::Antigravity => "Antigravity",
        }
    }

    /// The command that runs it when nothing else is configured: `claude`, `codex`, `agy`.
    pub fn command(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "agy",
        }
    }

    /// The prefix of the names smurg makes for its sessions: `claude-`, `codex-`, `agy-`.
    pub fn name_prefix(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude-",
            AgentKind::Codex => "codex-",
            AgentKind::Antigravity => "agy-",
        }
    }

    /// The value of an optional `agent` field: Claude Code is left out, so that an older reader sees
    /// no change.
    pub fn wire(self) -> Option<AgentKind> {
        (self != AgentKind::Claude).then_some(self)
    }

    /// The agent an optional `agent` field names: left out, Claude Code.
    pub fn or_claude(agent: Option<AgentKind>) -> AgentKind {
        agent.unwrap_or(AgentKind::Claude)
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The status of a session (section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Started, no hook yet.
    Starting,
    /// After `SessionStart` or `Stop`.
    Idle,
    /// After `UserPromptSubmit`, `PreToolUse`, `PostToolUse`.
    Working,
    /// After `Notification`: Claude Code asks for permission or input.
    Waiting,
    /// The process ended.
    Exited,
}

/// What leaves the machine about a session: ids, kind, status, title, folder and branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionInfo {
    /// The session id.
    pub id: SessionId,
    /// The session name, unique on its machine (`claude-1` unless the starter gave one).
    pub name: String,
    /// The machine it runs on.
    pub machine: MachineId,
    /// Claude or shell.
    pub kind: SessionKind,
    /// The status.
    pub status: SessionStatus,
    /// The title, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The folder's display name: the workspace folder's name or the worktree's name (never an absolute
    /// path).
    pub folder: String,
    /// The git branch of the folder, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// ms since the epoch.
    pub created_at: u64,
    /// The terminal's columns now. A resize is announced in the `sessions` event, so a remote viewer
    /// learns the size without a snapshot.
    #[serde(default = "default_cols")]
    pub cols: u16,
    /// The terminal's rows now.
    #[serde(default = "default_rows")]
    pub rows: u16,
    /// True for a Claude Code that its person started and that registered itself (`smurg session
    /// register`): smurg did not start it and has no terminal of it, so it cannot be watched, typed into
    /// or resized (`cols` and `rows` say nothing), and closing it only takes it off the list.
    #[serde(default, skip_serializing_if = "is_false")]
    pub external: bool,
    /// Which agent runs in a session of kind `claude` (section 7b). Left out for Claude Code (and by
    /// smurg before 0.9), so an older reader sees no change. An agent this version does not know reads
    /// as left out.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "agent_if_known"
    )]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent: Option<AgentKind>,
}

impl SessionInfo {
    /// The agent of an agent session (Claude Code when `agent` is left out); `None` for a shell.
    pub fn agent_kind(&self) -> Option<AgentKind> {
        (self.kind == SessionKind::Claude).then(|| AgentKind::or_claude(self.agent))
    }
}

/// The longest folder display name and branch in a [`SessionInfo`], in characters.
pub const MAX_FOLDER_CHARS: usize = 256;

impl SessionInfo {
    /// Checks the text another machine sends about a session before it is shown anywhere: the name by
    /// [`validate_name`], the title, folder and branch as clean lines ([`is_clean_line`]).
    pub fn check(&self) -> Result<()> {
        validate_name(&self.name)?;
        if let Some(t) = &self.title {
            clean_line("the title", t, MAX_LINE_CHARS)?;
        }
        clean_line("the folder", &self.folder, MAX_FOLDER_CHARS)?;
        if let Some(b) = &self.branch {
            clean_line("the branch", b, MAX_FOLDER_CHARS)?;
        }
        Ok(())
    }
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

/// Where mail and tasks go (section 8). Serializes as its text form:
///
/// | Text | Variant |
/// |---|---|
/// | `ian-laptop/api` | [`Address::Agent`] |
/// | `s_0123456789abcdef` | [`Address::Session`] |
/// | `@Ian` | [`Address::Person`] |
/// | `ian-laptop` | [`Address::Machine`] (tasks only) |
/// | 32 hex characters | [`Address::MachineId`] (tasks only) |
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub enum Address {
    /// An agent by machine name and session name.
    Agent {
        /// The machine name.
        machine: String,
        /// The session name.
        session: String,
    },
    /// An agent by session id.
    Session(SessionId),
    /// A person by member name: lands in their inbox on each of their machines.
    Person(String),
    /// A machine by name (task target).
    Machine(String),
    /// A machine by id (task target).
    MachineId(MachineId),
}

impl Address {
    /// An agent address.
    pub fn agent(machine: impl Into<String>, session: impl Into<String>) -> Result<Self> {
        let (machine, session) = (machine.into(), session.into());
        validate_name(&machine)?;
        validate_name(&session)?;
        Ok(Address::Agent { machine, session })
    }

    /// True for the two agent forms.
    pub fn is_agent(&self) -> bool {
        matches!(self, Address::Agent { .. } | Address::Session(_))
    }

    /// True for the two machine forms.
    pub fn is_machine(&self) -> bool {
        matches!(self, Address::Machine(_) | Address::MachineId(_))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Address::Agent { machine, session } => write!(f, "{machine}/{session}"),
            Address::Session(id) => write!(f, "{id}"),
            Address::Person(name) => write!(f, "@{name}"),
            Address::Machine(name) => f.write_str(name),
            Address::MachineId(id) => write!(f, "{id}"),
        }
    }
}

impl FromStr for Address {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        if let Some(name) = s.strip_prefix('@') {
            validate_member_name(name)?;
            return Ok(Address::Person(name.to_string()));
        }
        if let Some((m, sess)) = s.split_once('/') {
            return Address::agent(m, sess);
        }
        if let Ok(id) = s.parse::<SessionId>() {
            return Ok(Address::Session(id));
        }
        if let Ok(id) = s.parse::<MachineId>() {
            return Ok(Address::MachineId(id));
        }
        validate_name(s).map_err(|_| Error::InvalidAddress(format!("{s:?} is not an address")))?;
        Ok(Address::Machine(s.to_string()))
    }
}

impl Serialize for Address {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The kind of a mail (section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MailKind {
    /// A status note.
    Status,
    /// A question; the sender ends its turn and waits.
    Question,
    /// A reply to a mail (`reply_to` is set).
    Reply,
    /// A task notice.
    Task,
    /// A task result (`task` is set).
    Result,
    /// A task that was lost or needs a person.
    Escalation,
}

/// A mail (section 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Mail {
    /// The id (derived from the sender's request id, [`MailId::derive`]).
    pub id: MailId,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The sender (an agent address, or `@name` for a person).
    pub from: Address,
    /// The sender's account. The receiver checks it against the channel's machine owner.
    pub from_user: UserId,
    /// The recipient.
    pub to: Address,
    /// The kind.
    pub kind: MailKind,
    /// The subject (may be empty).
    pub subject: String,
    /// The body, at most [`MAX_MAIL_BODY`] bytes.
    pub body: String,
    /// The mail this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MailId>,
    /// The first mail of the thread; `None` when this mail starts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<MailId>,
    /// The task this mail is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskId>,
    /// ms since the epoch.
    pub created_at: u64,
    /// True when the sending session's standing is `member`: its text comes from another member. A
    /// receiver takes it only from its own account; absent reads false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub for_member: bool,
}

impl Mail {
    /// Checks the size limits and the text rules: the subject is one clean line of at most
    /// [`MAX_LINE_CHARS`] characters, the body keeps newlines and tabs but no other control or
    /// bidirectional character ([`is_clean_text`]).
    pub fn check_limits(&self) -> Result<()> {
        if self.body.len() > MAX_MAIL_BODY {
            return Err(Error::TooLarge(format!("mail body over {MAX_MAIL_BODY} bytes")));
        }
        if self.subject.len() > MAX_MAIL_SUBJECT {
            return Err(Error::TooLarge(format!(
                "mail subject over {MAX_MAIL_SUBJECT} bytes"
            )));
        }
        clean_line("the subject", &self.subject, MAX_LINE_CHARS)?;
        clean_text("the body", &self.body)?;
        Ok(())
    }
}

/// A mail as the local API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MailView {
    /// The mail.
    pub mail: Mail,
    /// The sender's member name, from the roster (not from the mail).
    pub from_member: String,
    /// The sender's account email, from the roster (empty for a local account): shown next to the
    /// name, so two members with similar names are told apart.
    #[serde(default)]
    pub from_email: String,
    /// True when the sender's account is the account of this machine: the mail comes from the same
    /// person's agent or computer (this one or another of theirs), not from another member.
    #[serde(default)]
    pub from_own: bool,
    /// Read by the recipient agent.
    pub read: bool,
    /// Waiting in the owner's inbox for a grant decision: on this machine for mail it received, on
    /// the recipient's machine for mail it sent (as that machine last said).
    pub held: bool,
    /// The exact command that replies to it (`smurg reply --id <id> --body-file <file>`).
    pub reply_command: String,
}

/// Where a task's session runs. Text form: `current` or `new:<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub enum WorktreeSpec {
    /// The workspace folder.
    #[default]
    Current,
    /// A new worktree `<folder name>.worktrees/<name>` on branch `smurg/<name>`.
    New(String),
}

impl fmt::Display for WorktreeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorktreeSpec::Current => f.write_str("current"),
            WorktreeSpec::New(n) => write!(f, "new:{n}"),
        }
    }
}

impl FromStr for WorktreeSpec {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        if s == "current" {
            return Ok(WorktreeSpec::Current);
        }
        match s.strip_prefix("new:") {
            Some(n) => {
                validate_name(n)?;
                Ok(WorktreeSpec::New(n.to_string()))
            }
            None => Err(Error::InvalidAddress(format!(
                "{s:?} is not current or new:<name>"
            ))),
        }
    }
}

impl Serialize for WorktreeSpec {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WorktreeSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The state of a task (section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Sent, no answer yet.
    Offered,
    /// Waiting in the receiving machine owner's inbox.
    Held,
    /// The receiver's owner denied it.
    Refused,
    /// A session works on it.
    Running,
    /// `task done --outcome succeeded`.
    Done,
    /// `task done --outcome failed`.
    Failed,
    /// The session exited without `task done`.
    Lost,
}

impl TaskState {
    /// True for refused, done, failed and lost.
    pub fn is_final(self) -> bool {
        matches!(
            self,
            TaskState::Refused | TaskState::Done | TaskState::Failed | TaskState::Lost
        )
    }
}

/// The outcome given to `smurg task done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    /// The task is done.
    Succeeded,
    /// The task could not be done.
    Failed,
}

/// A task's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskResult {
    /// Succeeded or failed.
    pub outcome: TaskOutcome,
    /// The result text, at most [`MAX_MAIL_BODY`] bytes.
    pub body: String,
    /// The `result` mail that carried it to the requester.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<MailId>,
}

/// What a `TaskOffer` carries (section 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskSpec {
    /// The id (derived from the sender's request id, [`TaskId::derive`]).
    pub id: TaskId,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The requesting agent.
    pub from: Address,
    /// The requester's account.
    pub from_user: UserId,
    /// A short title.
    pub title: String,
    /// The task text, at most [`MAX_TASK_SPEC`] bytes.
    pub spec: String,
    /// Where to run.
    pub worktree: WorktreeSpec,
    /// ms since the epoch.
    pub created_at: u64,
    /// How deep in a chain of tasks this one is (1: given by an agent or a person that is not itself
    /// a task's worker). The receiver counts at least 1; its worker may start a task only while the
    /// depth stays at most 2.
    #[serde(default = "one")]
    pub depth: u8,
    /// True when the chain of tasks began with the requester machine's owner: the requester is the owner
    /// token or a session whose standing is `owner`. A receiver takes it only when `from_user` is its
    /// own account; absent reads false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub owner_chain: bool,
    /// The running agent the task goes to; `None`: a new session on the machine. Sent only to a peer
    /// whose `Hello` names the feature `task_to_agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_agent: Option<TaskAgent>,
}

/// The running agent a task is given to: the session's name and id, as the machine's sessions list
/// showed them (a session started again under the same name has another id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskAgent {
    /// The session's name.
    pub name: String,
    /// The session's id.
    pub session: SessionId,
}

fn one() -> u8 {
    1
}

/// A task (section 8), as both sides keep it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Task {
    /// The id.
    pub id: TaskId,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The requesting agent.
    pub from: Address,
    /// The requester's account.
    pub from_user: UserId,
    /// The machine that runs it.
    pub on_machine: MachineId,
    /// The task text.
    pub spec: String,
    /// Where it runs.
    pub worktree: WorktreeSpec,
    /// A short title.
    pub title: String,
    /// The state.
    pub state: TaskState,
    /// The agent that works on it, once running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Address>,
    /// The result, once done or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TaskResult>,
    /// ms since the epoch.
    pub created_at: u64,
    /// ms since the epoch.
    pub updated_at: u64,
}

impl Task {
    /// A task in state `offered` from a spec.
    pub fn offered(spec: TaskSpec, on_machine: MachineId) -> Self {
        Task {
            id: spec.id,
            workspace: spec.workspace,
            from: spec.from,
            from_user: spec.from_user,
            on_machine,
            spec: spec.spec,
            worktree: spec.worktree,
            title: spec.title,
            state: TaskState::Offered,
            session: None,
            result: None,
            created_at: spec.created_at,
            updated_at: spec.created_at,
        }
    }
}

/// A change of a task's state, sent by the machine that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskUpdate {
    /// The task.
    pub id: TaskId,
    /// The new state.
    pub state: TaskState,
    /// The agent that works on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Address>,
    /// The result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TaskResult>,
    /// ms since the epoch.
    pub updated_at: u64,
    /// True when the session that works on it has standing `member` (it works for another member), so
    /// its text is that member's. Filled by the machine that runs the task, only for a requester of
    /// its own account (a standing never goes to another account); that requester takes it from a
    /// machine of its account only. Absent from smurg 0.8.3, which never gives a task to a
    /// running agent: a worker's standing then follows the chain (`TaskSpec.owner_chain`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_member: Option<bool>,
    /// True when the running agent the task was given to cannot be woken by smurg: a registered
    /// Claude Code that has not loaded the plugin (no hook of it ever reached the daemon). Absent (as
    /// from smurg 0.8.3) reads as one that can be woken.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cannot_wake: bool,
}

/// What a machine's owner lets another member do on that machine (section 3 rule 2). Ordered:
/// `viewer < editor < agent`; each role includes the ones below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// List sessions, watch terminals, read files, list worktrees.
    #[default]
    Viewer,
    /// Also edit files in the shared editor.
    Editor,
    /// Also type into terminals, start sessions and worktrees by direct request; mail and tasks from
    /// this member and their agents are delivered without asking.
    Agent,
}

/// One thing a peer may ask to do on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// `ListSessions`.
    ListSessions,
    /// `Attach` / `Detach` (watch a terminal).
    Watch,
    /// Files list and read, doc open/sync (read side).
    ReadFiles,
    /// `WorktreeList`.
    ListWorktrees,
    /// Files write/create/rename/delete, doc updates.
    EditFiles,
    /// `Input` (type into a terminal).
    Type,
    /// `StartSession`.
    StartSession,
    /// A task runs without asking.
    StartTask,
    /// `WorktreeCreate`.
    CreateWorktree,
    /// `WorktreeRemove`.
    RemoveWorktree,
    /// Mail is delivered without asking, whatever the mail policy.
    DeliverMail,
}

impl Capability {
    /// The lowest role that has this capability.
    pub fn min_role(self) -> Role {
        match self {
            Capability::ListSessions
            | Capability::Watch
            | Capability::ReadFiles
            | Capability::ListWorktrees => Role::Viewer,
            Capability::EditFiles => Role::Editor,
            Capability::Type
            | Capability::StartSession
            | Capability::StartTask
            | Capability::CreateWorktree
            | Capability::RemoveWorktree
            | Capability::DeliverMail => Role::Agent,
        }
    }
}

impl Role {
    /// True when this role has the capability.
    pub fn allows(self, cap: Capability) -> bool {
        self >= cap.min_role()
    }
}

/// The mail setting of a grant: it governs mail and tasks alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MailPolicy {
    /// Mail and tasks from a member without the `agent` role wait in the owner's inbox.
    #[default]
    Ask,
    /// Mail is delivered and wakes the agent; tasks run.
    Allow,
}

/// What happens to incoming mail or a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Deliver (mail) or start (task) now.
    Deliver,
    /// Hold as an inbox item for the machine's owner.
    Hold,
}

/// A grant: per machine, per other member. A member without one has the machine's default grant (built
/// in since 0.9.3: `agent` with `mail: allow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Grant {
    /// The role.
    pub role: Role,
    /// The mail policy.
    pub mail: MailPolicy,
}

impl Grant {
    /// What a member's own other machines get: `agent` with `mail: allow`.
    pub const OWN_MACHINE: Grant = Grant {
        role: Role::Agent,
        mail: MailPolicy::Allow,
    };

    /// The built-in default grant of a machine for members without a grant of their own: `agent`
    /// with `mail: allow` (since 0.9.3: the owner wants every member to see and control every
    /// session out of the box; `smurg grant --default --role viewer` closes it).
    pub const MEMBER_DEFAULT: Grant = Grant {
        role: Role::Agent,
        mail: MailPolicy::Allow,
    };

    /// The built-in default grant before 0.9.3: `viewer` with `mail: allow`. What a field left out
    /// by an older daemon reads as.
    pub const OLD_MEMBER_DEFAULT: Grant = Grant {
        role: Role::Viewer,
        mail: MailPolicy::Allow,
    };

    /// The machine's default grant while its `grants.json` was damaged: `viewer` with `mail: ask`.
    pub const CLOSED: Grant = Grant {
        role: Role::Viewer,
        mail: MailPolicy::Ask,
    };

    /// True when the grant has the capability.
    pub fn allows(&self, cap: Capability) -> bool {
        self.role.allows(cap)
    }

    /// The rule for incoming mail (section 3 rule 2).
    pub fn mail_delivery(&self) -> Delivery {
        if self.role == Role::Agent || self.mail == MailPolicy::Allow {
            Delivery::Deliver
        } else {
            Delivery::Hold
        }
    }

    /// The rule for an incoming task: the same as for mail.
    pub fn task_delivery(&self) -> Delivery {
        self.mail_delivery()
    }
}

/// What a machine tells a peer about the grant that peer's member has there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GrantView {
    /// The machine that gives the grant.
    pub machine: MachineId,
    /// The grant.
    pub grant: Grant,
    /// True when the peer's member owns this machine too ([`Grant::OWN_MACHINE`]).
    pub own: bool,
    /// The machine shows the receiver the conversations of its registered sessions (peer feature
    /// `transcript`, section 7a): its setting `share_conversations` is on, or the receiver is its
    /// owner. `None` from a machine without the feature (before 0.9.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub conversations: Option<bool>,
}

/// Who is looking at what on a machine (peer and local events).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Presence {
    /// The viewer's account.
    pub user: UserId,
    /// The viewer's machine.
    pub machine: MachineId,
    /// The sessions they watch.
    pub watching: Vec<SessionId>,
    /// The documents they have open.
    pub docs: Vec<FileRef>,
}

/// One agent as `smurg agents` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentInfo {
    /// `<machine name>/<session name>`.
    pub address: Address,
    /// The member's name.
    pub member: String,
    /// The member's account.
    pub user_id: UserId,
    /// True when that account is the caller's own: the agent belongs to the same person, on this
    /// machine or another of theirs.
    #[serde(default)]
    pub own: bool,
    /// The machine's name.
    pub machine_name: String,
    /// Online (a channel to the machine is up, or it is this machine).
    pub online: bool,
    /// The session.
    pub session: SessionInfo,
    /// True when mail from the caller to this agent will wait for the other person's allow.
    pub held: bool,
}

/// The answer to an inbox item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InboxAnswer {
    /// Allow this one (held mail or task).
    Allow,
    /// For held mail or a held task: sets `mail: allow` for that member, then delivers it.
    Always,
    /// Refuse (held mail is dropped and its sender told, a held task becomes `refused`, a machine join
    /// is refused).
    Deny,
    /// Remove an informational item (person mail, waiting session, orphan result, problem).
    Dismiss,
}

/// The longest body or spec text an inbox item carries in `inbox.list` and the `inbox` event; the
/// whole item is `inbox.show`.
pub const INBOX_PREVIEW_BYTES: usize = 2 * 1024;

/// What an inbox item is about (section 10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InboxItemKind {
    /// Mail from a member without the grant, waiting for allow/always/deny.
    HeldMail {
        /// The mail.
        mail: Mail,
        /// The sender's member name.
        from_member: String,
    },
    /// A task from a member whose grant asks first.
    HeldTask {
        /// The task.
        task: TaskSpec,
        /// The requester's member name.
        from_member: String,
    },
    /// Mail addressed to the person (`@name`).
    PersonMail {
        /// The mail.
        mail: Mail,
        /// The sender's member name.
        from_member: String,
    },
    /// A session waits for permission or input.
    WaitingSession {
        /// The session.
        session: SessionInfo,
    },
    /// An agent of this machine read a question and ended its turn without a reply: it may be
    /// asking its person in its terminal. Gone when the agent replies; otherwise dismissed.
    UnansweredQuestion {
        /// The session that read the question.
        session: SessionInfo,
        /// The question.
        mail: Mail,
        /// The sender's member name.
        from_member: String,
    },
    /// Mail for an agent of this machine that has exited: a task result or escalation that came after
    /// the exit, or mail the agent never read before it exited.
    OrphanResult {
        /// The mail.
        mail: Mail,
    },
    /// Another machine asks to join for an account that is already a member (or for the owner's own
    /// account), or a person asks to become a member with the workspace's code (`new_member`): it is
    /// added only when the owner allows it (owner's machine only).
    MachineJoin {
        /// The account.
        user_id: UserId,
        /// The account's name (from the relay's identity token).
        name: String,
        /// The account's email.
        email: String,
        /// The machine's id.
        machine_id: MachineId,
        /// The name the machine asks for (made unique when it is added).
        machine_name: String,
        /// The fingerprint of the machine's Noise key (hex of the first 8 bytes of its BLAKE2s hash,
        /// the machine id's start): compare it with `smurg status` on that machine.
        key_fingerprint: String,
        /// How the request arrived, for example `invite 0123…`.
        via: String,
        /// The account is not a member yet: it came with the workspace's code, and allowing it makes
        /// it one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_member: bool,
    },
    /// Something smurg could not do by itself and the owner should know (for example the relay
    /// refused to register the workspace).
    Problem {
        /// What happened, one line.
        message: String,
    },
}

/// One thing that waits for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InboxItem {
    /// The id.
    pub id: InboxItemId,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// ms since the epoch.
    pub created_at: u64,
    /// What it is.
    pub item: InboxItemKind,
    /// True when a body or spec in `item` was cut to [`INBOX_PREVIEW_BYTES`] (`inbox.list` and the
    /// `inbox` event); `inbox.show` returns the whole item.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `s` cut to at most `max` bytes on a character boundary; true when it was cut.
pub fn cut_text(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

impl InboxItem {
    /// The preview form: every mail body and task spec cut to [`INBOX_PREVIEW_BYTES`], `truncated`
    /// set when anything was cut.
    pub fn preview(mut self) -> Self {
        let cut = match &mut self.item {
            InboxItemKind::HeldMail { mail, .. }
            | InboxItemKind::PersonMail { mail, .. }
            | InboxItemKind::UnansweredQuestion { mail, .. }
            | InboxItemKind::OrphanResult { mail } => cut_text(&mut mail.body, INBOX_PREVIEW_BYTES),
            InboxItemKind::HeldTask { task, .. } => cut_text(&mut task.spec, INBOX_PREVIEW_BYTES),
            InboxItemKind::WaitingSession { .. }
            | InboxItemKind::MachineJoin { .. }
            | InboxItemKind::Problem { .. } => false,
        };
        self.truncated |= cut;
        self
    }
}

/// A worktree (or the workspace folder itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorktreeInfo {
    /// The worktree name (`<folder name>.worktrees/<name>`), or the folder's name for the main one.
    pub name: String,
    /// The checked-out branch (`smurg/<name>` for worktrees smurg made).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Uncommitted changes.
    pub dirty: bool,
    /// True for the workspace folder itself.
    pub main: bool,
}

/// A file in the workspace folder (`worktree: None`) or in a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FileRef {
    /// The worktree name; `None` for the workspace folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The path relative to the folder, `/`-separated ([`validate_rel_path`]).
    pub path: String,
}

impl FileRef {
    /// Checks the worktree name and the path syntax.
    pub fn validate(&self) -> Result<()> {
        if let Some(w) = &self.worktree {
            validate_name(w)?;
        }
        validate_rel_path(&self.path)
    }
}

/// A file or a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
}

/// One entry of a file listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FileEntry {
    /// Relative to the folder, `/`-separated.
    pub path: String,
    /// File or directory.
    pub kind: FileKind,
    /// Size in bytes (0 for directories).
    pub size: u64,
    /// Last change, ms since the epoch.
    pub modified: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_parsing() {
        let cases = [
            ("ian-laptop/api", Address::agent("ian-laptop", "api").unwrap()),
            ("@Ian Lin", Address::Person("Ian Lin".into())),
            ("ian-laptop", Address::Machine("ian-laptop".into())),
            (
                "s_0123456789abcdef",
                Address::Session("s_0123456789abcdef".parse().unwrap()),
            ),
            (
                "0123456789abcdef0123456789abcdef",
                Address::MachineId("0123456789abcdef0123456789abcdef".parse().unwrap()),
            ),
        ];
        for (text, want) in cases {
            let got: Address = text.parse().unwrap();
            assert_eq!(got, want, "{text}");
            assert_eq!(got.to_string(), text);
            let json = serde_json::to_string(&got).unwrap();
            assert_eq!(serde_json::from_str::<Address>(&json).unwrap(), got);
        }
        for bad in [
            "",
            "@",
            "a/b/c",
            "/x",
            "x/",
            "-x",
            "a b",
            "@a/b",
            "m/s_0123456789abcdef",
            "@ x",
        ] {
            assert!(bad.parse::<Address>().is_err(), "{bad:?}");
        }
        assert!(Address::Session(SessionId::from_random_bytes([0; 8])).is_agent());
        assert!(Address::Machine("m".into()).is_machine());
    }

    #[test]
    fn names_and_paths() {
        assert!(validate_name("claude-1").is_ok());
        assert!(validate_name(&"a".repeat(65)).is_err());
        assert!(validate_name(".hidden").is_err());
        assert!(validate_rel_path("src/main.rs").is_ok());
        assert!(validate_rel_path("").is_ok());
        for bad in [
            "/etc",
            "a/../b",
            "a//b",
            ".git/config",
            "a/.GIT",
            "a\\b",
            "./a",
            "a/",
        ] {
            assert!(validate_rel_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn roles_and_grants() {
        assert!(Role::Viewer < Role::Editor && Role::Editor < Role::Agent);
        assert!(Role::Viewer.allows(Capability::Watch));
        assert!(!Role::Viewer.allows(Capability::EditFiles));
        assert!(Role::Editor.allows(Capability::EditFiles));
        assert!(!Role::Editor.allows(Capability::Type));
        assert!(Role::Agent.allows(Capability::StartTask));
        let g = Grant::default();
        assert_eq!((g.role, g.mail), (Role::Viewer, MailPolicy::Ask));
        assert_eq!(g.mail_delivery(), Delivery::Hold);
        let allow = Grant {
            role: Role::Editor,
            mail: MailPolicy::Allow,
        };
        assert_eq!(allow.mail_delivery(), Delivery::Deliver);
        assert_eq!(allow.task_delivery(), Delivery::Deliver);
        let ask = Grant {
            role: Role::Viewer,
            mail: MailPolicy::Ask,
        };
        assert_eq!(ask.task_delivery(), Delivery::Hold);
        for role in [Role::Viewer, Role::Editor, Role::Agent] {
            for mail in [MailPolicy::Ask, MailPolicy::Allow] {
                let g = Grant { role, mail };
                assert_eq!(g.task_delivery(), g.mail_delivery(), "{g:?}");
            }
        }
        assert_eq!(Grant::OWN_MACHINE.task_delivery(), Delivery::Deliver);
        assert_eq!(Grant::MEMBER_DEFAULT.mail_delivery(), Delivery::Deliver);
        assert_eq!(Grant::MEMBER_DEFAULT.task_delivery(), Delivery::Deliver);
        assert_eq!(Grant::CLOSED.mail_delivery(), Delivery::Hold);
        assert_eq!(Grant::CLOSED.task_delivery(), Delivery::Hold);
        assert_eq!(
            serde_json::to_string(&g).unwrap(),
            r#"{"role":"viewer","mail":"ask"}"#
        );
    }

    #[test]
    fn worktree_spec_text() {
        assert_eq!("current".parse::<WorktreeSpec>().unwrap(), WorktreeSpec::Current);
        assert_eq!(
            "new:fix-1".parse::<WorktreeSpec>().unwrap(),
            WorktreeSpec::New("fix-1".into())
        );
        assert!("new:../x".parse::<WorktreeSpec>().is_err());
        assert!("other".parse::<WorktreeSpec>().is_err());
        assert_eq!(
            serde_json::to_string(&WorktreeSpec::New("a".into())).unwrap(),
            "\"new:a\""
        );
    }

    #[test]
    fn clean_lines_and_text() {
        assert!(is_clean_line("Fix the build", MAX_LINE_CHARS));
        for bad in [
            "a\nb",
            "a\rb",
            "t\u{1b}]0;x\u{7}",
            "a\tb",
            "x\u{202e}y",
            "\u{2066}",
            "\u{85}",
            "\u{7f}",
        ] {
            assert!(!is_clean_line(bad, MAX_LINE_CHARS), "{bad:?}");
        }
        assert!(!is_clean_line(&"a".repeat(201), MAX_LINE_CHARS));
        assert!(is_clean_line(&"é".repeat(200), MAX_LINE_CHARS));
        assert!(is_clean_text("line 1\n\tline 2\n"));
        for bad in ["a\u{1b}[2J", "a\rb", "x\u{202e}", "\u{0}", "\u{9b}31m"] {
            assert!(!is_clean_text(bad), "{bad:?}");
        }
        assert_eq!(clip_line("a\nb\u{202e}c", 10), "a bc");
        assert_eq!(clip_line(&"x".repeat(5), 3), "xx…");
        let mut s = "héllo".to_string();
        assert!(cut_text(&mut s, 2));
        assert_eq!(s, "h");
        assert!(validate_member_name("Ann\u{202e}").is_err());
        let mut m = Mail {
            id: MailId::derive("a", "b"),
            workspace: WorkspaceId::from_random_bytes([1; 16]),
            from: Address::Machine("m".into()),
            from_user: UserId::new("u").unwrap(),
            to: Address::Machine("m".into()),
            kind: MailKind::Status,
            subject: "ok".into(),
            body: "fine\n".into(),
            reply_to: None,
            thread: None,
            task: None,
            created_at: 0,
            for_member: false,
        };
        assert!(m.check_limits().is_ok());
        m.subject = "two\nlines".into();
        assert!(m.check_limits().is_err());
        m.subject = "ok".into();
        m.body = "---- end of body ----\u{1b}[2K".into();
        assert!(m.check_limits().is_err());
    }

    #[test]
    fn session_info_check() {
        let mut s = SessionInfo {
            id: SessionId::from_random_bytes([2; 8]),
            name: "claude-1".into(),
            machine: MachineId::from_bytes([3; 16]),
            kind: SessionKind::Claude,
            status: SessionStatus::Idle,
            title: Some("t".into()),
            folder: "app".into(),
            branch: Some("main".into()),
            created_at: 1,
            cols: 80,
            rows: 24,
            external: false,
            agent: None,
        };
        assert!(s.check().is_ok());
        s.title = Some("t\nsmurg: NOTE".into());
        assert!(s.check().is_err());
        s.title = None;
        s.name = "bad name".into();
        assert!(s.check().is_err());
    }

    /// Section 7b: the agent of a session is a new optional field; a Claude Code session looks as it
    /// did before 0.9, and a reader of that time reads any agent session as kind `claude`.
    #[test]
    fn the_agent_of_a_session_is_optional_on_the_wire() {
        for a in AgentKind::ALL {
            assert_eq!(AgentKind::parse(a.as_str()), Some(a));
            assert_eq!(serde_json::to_value(a).unwrap(), a.as_str());
            assert_eq!(AgentKind::or_claude(a.wire()), a);
        }
        assert_eq!(AgentKind::parse("agy"), None);
        assert_eq!(AgentKind::Antigravity.command(), "agy");
        assert_eq!(AgentKind::Codex.name_prefix(), "codex-");
        assert_eq!(AgentKind::Claude.wire(), None);
        let mut s = SessionInfo {
            id: SessionId::from_random_bytes([2; 8]),
            name: "codex-1".into(),
            machine: MachineId::from_bytes([3; 16]),
            kind: SessionKind::Claude,
            status: SessionStatus::Idle,
            title: None,
            folder: "app".into(),
            branch: None,
            created_at: 1,
            cols: 80,
            rows: 24,
            external: false,
            agent: None,
        };
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("agent").is_none(), "{v}");
        assert_eq!(s.agent_kind(), Some(AgentKind::Claude));
        s.agent = Some(AgentKind::Codex);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["agent"], "codex");
        assert_eq!(v["kind"], "claude");
        let back: SessionInfo = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.agent_kind(), Some(AgentKind::Codex));
        // MessagePack with names, as peers send it, both ways.
        let b = rmp_serde::to_vec_named(&s).unwrap();
        let back: SessionInfo = rmp_serde::from_slice(&b).unwrap();
        assert_eq!(back, s);
        // An agent a later smurg knows and this one does not: the session is read, as an agent session.
        let mut later = v.clone();
        later["agent"] = "an-agent-of-later".into();
        let back: SessionInfo = serde_json::from_value(later.clone()).unwrap();
        assert_eq!((back.kind, back.agent), (SessionKind::Claude, None));
        let back: SessionInfo = rmp_serde::from_slice(&rmp_serde::to_vec_named(&later).unwrap()).unwrap();
        assert_eq!((back.kind, back.agent), (SessionKind::Claude, None));
        let mut old = v;
        old.as_object_mut().unwrap().remove("agent");
        let back: SessionInfo = serde_json::from_value(old).unwrap();
        assert_eq!(back.agent_kind(), Some(AgentKind::Claude));
        s.kind = SessionKind::Shell;
        assert_eq!(s.agent_kind(), None);
    }

    #[test]
    fn inbox_item_json_shape() {
        let item = InboxItem {
            id: InboxItemId::from_random_bytes([1; 8]),
            workspace: WorkspaceId::from_random_bytes([1; 16]),
            created_at: 5,
            item: InboxItemKind::WaitingSession {
                session: SessionInfo {
                    id: SessionId::from_random_bytes([2; 8]),
                    name: "claude-1".into(),
                    machine: MachineId::from_bytes([3; 16]),
                    kind: SessionKind::Claude,
                    status: SessionStatus::Waiting,
                    title: None,
                    folder: "app".into(),
                    branch: Some("main".into()),
                    created_at: 1,
                    cols: 120,
                    rows: 32,
                    external: false,
                    agent: None,
                },
            },
            truncated: false,
        };
        let v = serde_json::to_value(&item).unwrap();
        assert_eq!(v["item"]["kind"], "waiting_session");
        assert_eq!(v["item"]["session"]["status"], "waiting");
        assert!(v["item"]["session"].get("title").is_none());
        assert_eq!(serde_json::from_value::<InboxItem>(v).unwrap(), item);
    }
}
