//! Sessions (section 7): starting agent (`claude`, `codex`, `agy`: section 7b) and shell sessions on a
//! PTY, their environment, the hook status machine, input, resize, close and exit.

use crate::error::{ApiError, ApiResult};
use crate::pty::{AttachData, Chunk, ExitInfo, Pty, SpawnSpec};
use crate::state::{SessionRec, Ws};
use crate::{Daemon, Save, lock, util, worktree};
use smurg_proto::ids::{InboxItemId, MailId, SessionId, TaskId, UserId, WorkspaceId};
use smurg_proto::local::{
    AppPrompt, ExternalLink, HookEvent, HookParams, HookResult, NotePrompt, PROMPT_KEEP, PROMPT_MAX_BYTES,
    PROMPT_QUEUE_MAX, PromptAuthor, SessionPromptResult, SessionRegisterParams, SessionRegisterResult,
    SessionTranscriptParams, SessionTranscriptResult, SessionWaitParams, SessionWaitResult, Standing,
    prompt_note, wake_note,
};
use smurg_proto::types::{
    Address, AgentKind, Capability, MAX_LINE_CHARS, SessionInfo, SessionKind, SessionStatus, clean_line,
    validate_name,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{Notify, broadcast, oneshot, watch};

/// How a session was told about a mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The idle note was typed.
    Note,
    /// A `Stop` hook answer said so at this time.
    Stop(Instant),
}

/// The most live sessions of one workspace on a machine.
pub(crate) const MAX_LIVE_SESSIONS: usize = 32;

/// The refusal of a Claude Code that the plugin would register by itself outside every workspace
/// folder (or in one whose folder is the home folder or holds it).
const NO_WORKSPACE_HERE: &str = "this folder is in no workspace";

/// A session of this machine.
pub struct Session {
    /// The id.
    pub id: SessionId,
    /// The workspace.
    pub workspace: WorkspaceId,
    pub(crate) token: String,
    /// An agent or a shell.
    pub kind: SessionKind,
    /// The agent of a session of kind `claude` (Claude Code for a shell, where it means nothing).
    pub agent: AgentKind,
    /// The terminal.
    pub pty: Arc<Pty>,
    /// The standing (section 3 rule 5), set when the session is made and never changed.
    standing: Standing,
    pub(crate) meta: Mutex<Meta>,
    pub(crate) mail_notify: Notify,
}

/// The mutable part of a session. Lock order: the daemon state first, then this.
pub(crate) struct Meta {
    pub info: SessionInfo,
    pub last_hook: Option<HookEvent>,
    pub started: Instant,
    /// When a person last typed into the terminal.
    pub last_input: Option<Instant>,
    /// The unread mail a wake was already given for: by the idle note (for good), or in a `Stop`
    /// answer at a time (the idle note still goes out when it stays unread for `stop_grace`).
    pub woken_for: BTreeMap<MailId, Woken>,
    /// `check --wait` calls blocked on this session's mailbox.
    pub waiters: usize,
    /// An idle note is being typed.
    pub noting: bool,
    /// The inbox item for `starting` too long or `waiting`.
    pub status_item: Option<InboxItemId>,
    /// What a person typed that may not be submitted yet: the idle note waits (section 8).
    pub draft: Draft,
    /// The last key a person pressed was Enter.
    pub enter_last: bool,
    /// A registered session only: when it last ran a hook or a `smurg` command. It stands in for the
    /// terminal's silence in the status fallbacks.
    pub last_active: Instant,
    /// A registered session only: the `session.wait` that tells it about mail and hands it its owner's
    /// prompts while it is idle. A newer one replaces it (the older gets nothing).
    pub waker: Option<Waker>,
    /// A registered session only: the plugin's hook registered it (`auto`) or a `session.wait` came
    /// from it once, so smurg can wake it although no other hook came yet.
    pub waited: bool,
    /// A registered session only: where its Claude Code keeps the conversation (`transcript_path` of
    /// its hooks), read for its owner by `session.transcript`.
    pub transcript: Option<std::path::PathBuf>,
    /// A registered session only: the prompts its owner wrote for it (`session.prompt`), oldest
    /// first, the last [`PROMPT_KEEP`]. They are kept in memory only: a prompt that still waits when
    /// the daemon stops is gone.
    pub prompts: Vec<AppPrompt>,
    /// The number of the last prompt.
    pub last_prompt: u64,
    /// The agent (as [`Session::agent`]).
    pub agent: AgentKind,
    /// The agent's own session id (Codex's thread id, Antigravity's conversation id), from the
    /// `claude_session_id` of its last hook or its register. A Codex is woken by it (`codex queue
    /// --thread`); a registered Codex or Antigravity is found by it (its second link file).
    pub agent_session: Option<String>,
    /// A Codex only: when `codex queue` last failed to hand it a note. The next one is tried a minute
    /// later; meanwhile a session smurg started gets the note typed, and a registered one at its `Stop`.
    pub queue_failed: Option<Instant>,
}

/// The pending `session.wait` of a registered session.
pub(crate) struct Waker {
    pub tx: oneshot::Sender<SessionWaitResult>,
    /// The caller prints prompts ([`SessionWaitParams::prompts`]); one from before them is told about
    /// mail only.
    pub prompts: bool,
    /// The caller prints the note the daemon made ([`SessionWaitParams::note`]): only such a caller is
    /// handed another member's prompts.
    pub note: bool,
}

/// The text that hands these prompts over ([`prompt_note`]): who wrote each, then the mail note.
pub(crate) fn note_of(prompts: &[AppPrompt], unread: usize) -> String {
    let notes: Vec<NotePrompt<'_>> = prompts.iter().map(NotePrompt::from).collect();
    prompt_note(&notes, unread)
}

/// The ids of these prompts.
pub(crate) fn ids_of(prompts: &[AppPrompt]) -> Vec<u64> {
    prompts.iter().map(|p| p.id).collect()
}

impl Meta {
    /// The prompts that wait, oldest first. First the waiting prompts of members who may not write
    /// prompts here now (`may`: they lost the role `agent`, or the owner turned
    /// `share_conversations` off) are dropped: what the note says of them must be true when it is
    /// handed over.
    pub(crate) fn waiting_prompts(&mut self, may: impl Fn(&UserId) -> bool) -> Vec<AppPrompt> {
        self.prompts
            .retain(|p| p.delivered_ms.is_some() || p.from.as_ref().is_none_or(|a| may(&a.user_id)));
        self.prompts
            .iter()
            .filter(|p| p.delivered_ms.is_none())
            .cloned()
            .collect()
    }

    /// These prompts were handed to the agent now.
    pub(crate) fn hand_over(&mut self, ids: &[u64]) {
        let now = util::now_ms();
        for p in self.prompts.iter_mut().filter(|p| ids.contains(&p.id)) {
            p.delivered_ms = Some(now);
        }
    }

    /// The prompts and whether a hook waits for a wake, as `session.prompt` answers them.
    pub(crate) fn prompts_now(&self) -> SessionPromptResult {
        SessionPromptResult {
            prompts: self.prompts.clone(),
            listens: self.listens(),
        }
    }

    /// A prompt reaches the session while it is idle: a `session.wait` of it is pending (Claude Code),
    /// or it is a Codex whose thread id is known (`codex queue`, section 7b).
    pub(crate) fn listens(&self) -> bool {
        self.waker.as_ref().is_some_and(|w| !w.tx.is_closed())
            || (self.agent == AgentKind::Codex && self.agent_session.is_some())
    }

    /// A new `Meta` for a session that starts now.
    pub(crate) fn new(info: SessionInfo, agent: AgentKind) -> Meta {
        Meta {
            info,
            last_hook: None,
            started: Instant::now(),
            last_input: None,
            woken_for: BTreeMap::new(),
            waiters: 0,
            noting: false,
            status_item: None,
            draft: Draft::None,
            enter_last: false,
            last_active: Instant::now(),
            waker: None,
            waited: false,
            transcript: None,
            prompts: Vec::new(),
            last_prompt: 0,
            agent,
            agent_session: None,
            queue_failed: None,
        }
    }
}

/// What a person typed into a session that may still be in its prompt (section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Draft {
    /// Nothing.
    #[default]
    None,
    /// Keys typed while the session was `waiting`: the answer to a dialog. It ends when the turn goes on.
    Dialog,
    /// Typed at any other time: it may be text in the prompt. Only a submitted prompt, Ctrl-C, Ctrl-U,
    /// a session start right after an Enter, or a screen that shows the empty input box ends it.
    Text,
}

impl Draft {
    pub fn is_set(self) -> bool {
        self != Draft::None
    }
}

impl Session {
    /// The session's info now.
    pub fn info(&self) -> SessionInfo {
        lock(&self.meta).info.clone()
    }

    /// The status now.
    pub fn status(&self) -> SessionStatus {
        lock(&self.meta).info.status
    }

    /// The session's name.
    pub fn name(&self) -> String {
        lock(&self.meta).info.name.clone()
    }

    /// The standing (section 3 rule 5): `owner` or `member`, fixed when the session was made.
    pub fn standing(&self) -> Standing {
        self.standing
    }

    pub(crate) fn token_matches(&self, token: &str) -> bool {
        util::secret_eq(&self.token, token)
    }
}

/// What to start.
pub(crate) struct StartReq {
    pub ws: WorkspaceId,
    pub kind: SessionKind,
    /// The agent of kind `claude`; `None`: the machine's default agent ([`Daemon::default_agent`]).
    pub agent: Option<AgentKind>,
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub task: Option<TaskId>,
    /// The new session's standing (section 3 rule 5).
    pub standing: Standing,
}

/// The environment of a session: `base` (the daemon's own) without the variables Claude Code sets in the
/// processes it starts ([`crate::config::is_child_env`]) and without every `SMURG_` variable, then
/// smurg's own. The same for every standing.
pub(crate) fn session_env(
    base: impl Iterator<Item = (String, String)>,
    path: String,
    socket: String,
    id: &SessionId,
    token: &str,
    ws: &WorkspaceId,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = base
        .filter(|(k, v)| !crate::config::is_child_env(k, v) && !k.starts_with("SMURG_"))
        .filter(|(k, _)| {
            !["PATH", "TERM", "COLORTERM"]
                .iter()
                .any(|n| crate::os::same_variable(k, n))
        })
        .collect();
    env.push(("PATH".into(), path));
    env.push(("TERM".into(), "xterm-256color".into()));
    env.push(("COLORTERM".into(), "truecolor".into()));
    env.push(("SMURG_SOCKET".into(), socket));
    env.push(("SMURG_SESSION".into(), id.to_string()));
    env.push(("SMURG_SESSION_TOKEN".into(), token.to_string()));
    env.push(("SMURG_WORKSPACE".into(), ws.to_string()));
    env
}

/// Takes a Claude Code process id off [`Daemon::registering`] when its register is done, on every path.
struct Registering<'a> {
    daemon: &'a Daemon,
    pid: u32,
}

impl Drop for Registering<'_> {
    fn drop(&mut self) {
        lock(&self.daemon.registering).remove(&self.pid);
    }
}

/// The file a program name stands for: a name with a `/` is that path; another name is the first executable
/// file of that name in the directories of `path`.
fn find_program(program: &str, path: &str) -> Option<std::path::PathBuf> {
    crate::os::find_program_here(program, path)
}

impl Daemon {
    /// This machine's name in a workspace: the roster's (the owner may have made it unique at the
    /// join), else the configured name.
    pub(crate) fn name_in(&self, ws: &Ws) -> String {
        ws.roster
            .machine(&self.machine_id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| self.machine_name.clone())
    }

    /// [`Daemon::name_in`] by workspace id.
    pub(crate) fn name_in_ws(&self, ws: &WorkspaceId) -> String {
        self.state()
            .workspaces
            .get(ws)
            .map(|w| self.name_in(w))
            .unwrap_or_else(|| self.machine_name.clone())
    }

    /// The agent address of a local session.
    pub(crate) fn agent_address(&self, ws: &Ws, name: &str) -> Address {
        Address::Agent {
            machine: self.name_in(ws),
            session: name.to_string(),
        }
    }

    pub(crate) async fn start_session(self: &Arc<Self>, req: StartReq) -> ApiResult<Arc<Session>> {
        if req.kind == SessionKind::Shell && req.prompt.is_some() {
            return Err(ApiError::bad("a shell session takes no prompt"));
        }
        if let Some(n) = &req.name {
            validate_name(n).map_err(|_| {
                ApiError::bad(format!(
                    "{n:?} is not a valid session name (1 to 64 of A-Z a-z 0-9 . _ -)"
                ))
            })?;
        }
        let agent = match req.kind {
            SessionKind::Claude => req.agent.unwrap_or_else(|| self.default_agent()),
            SessionKind::Shell => AgentKind::Claude,
        };
        // Said before anything is made (a worktree, a record): a daemon started by a service or another program
        // may not have the `PATH` of the person's terminal.
        // The agent's program file (Windows only: the system finds only `.exe` files by a bare name).
        let mut program_file: Option<std::path::PathBuf> = None;
        if req.kind == SessionKind::Claude {
            let path = self.session_path();
            let bin = self.cfg.agent_bin(agent);
            let Some(found) = find_program(bin, &path) else {
                return Err(ApiError::not_found(format!(
                    "{} ({bin:?}) was not found; this daemon's PATH is {path:?}. Install {}, or \
                     restart the daemon where `{}` is on PATH, or with {} set to its full path",
                    agent.label(),
                    agent.label(),
                    agent.command(),
                    crate::config::Config::agent_bin_var(agent),
                )));
            };
            if cfg!(windows) {
                // A `.cmd` file is run by `cmd.exe`, which reads every argument as its own syntax: a
                // prompt with `&` or `%NAME%` in it would run other commands. Never start one.
                if crate::os::is_batch_file(&found) {
                    return Err(ApiError::bad(format!(
                        "{} is the batch file {} on this computer, and smurg starts no batch file in a session \
                         (cmd.exe would read a prompt as commands). Set {} to the full path of the program's .exe",
                        agent.label(),
                        found.display(),
                        crate::config::Config::agent_bin_var(agent),
                    )));
                }
                program_file = Some(found);
            }
            // Codex and Antigravity take no plugin folder on their command line: smurg's hooks come
            // only from the plugin installed in them (section 7b).
            if !crate::config::agent_plugin_installed(&self.paths, agent) {
                return Err(ApiError::conflict(format!(
                    "the smurg plugin is not installed in {} on this machine (or is of another smurg version): run `smurg setup` first",
                    agent.label()
                )));
            }
        }
        if let Some(p) = &req.prompt
            && p.len() > smurg_proto::types::MAX_TASK_SPEC + 16 * 1024
        {
            return Err(ApiError::too_large("the first prompt is too long"));
        }
        if let Some(t) = &req.title {
            clean_line("the title", t, MAX_LINE_CHARS)?;
        }
        {
            let live = self
                .all_sessions()
                .iter()
                .filter(|s| s.workspace == req.ws && !s.pty.has_exited())
                .count();
            if live >= MAX_LIVE_SESSIONS {
                return Err(ApiError::conflict(format!(
                    "{live} sessions run in this workspace on this machine (at most {MAX_LIVE_SESSIONS}): close some first"
                )));
            }
        }
        let (folder, folder_name) = {
            let st = self.state();
            let ws = st
                .workspaces
                .get(&req.ws)
                .ok_or_else(|| ApiError::not_found("no such workspace"))?;
            (ws.meta.folder.clone(), ws.folder_name())
        };
        let (cwd, display) = match &req.worktree {
            Some(w) => {
                validate_name(w).map_err(|_| ApiError::bad(format!("{w:?} is not a worktree name")))?;
                let p = worktree::worktree_path(&folder, w);
                if !p.is_dir() {
                    return Err(ApiError::not_found(format!("no worktree named {w:?}")));
                }
                (p, w.clone())
            }
            None => (folder.clone(), folder_name),
        };
        if !cwd.is_dir() {
            return Err(ApiError::not_found(format!(
                "the workspace folder {} does not exist",
                cwd.display()
            )));
        }
        let branch = worktree::current_branch(&cwd).await;
        let id = SessionId::from_random_bytes(util::random8()?);
        let token = util::random_hex(32)?;

        let prefix = match req.kind {
            SessionKind::Claude => agent.name_prefix(),
            SessionKind::Shell => "shell-",
        };
        let name = self.pick_name(prefix, req.name.as_deref())?;

        let env = session_env(
            std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))),
            self.session_path(),
            self.paths.socket().to_string_lossy().into_owned(),
            &id,
            &token,
            &req.ws,
        );
        let (program, args) = match (req.kind, agent) {
            // `codex [--no-daemon] [-c …] -- <prompt>`: Codex has its hooks from its installed plugin,
            // and no name option.
            (SessionKind::Claude, AgentKind::Codex) => {
                let mut args = crate::wake::codex_start_options(self).await;
                if let Some(p) = &req.prompt {
                    args.push("--".into());
                    args.push(p.clone());
                }
                (self.cfg.codex_bin.clone(), args)
            }
            // `agy --prompt-interactive <prompt>`: the prompt is one argument after the option.
            (SessionKind::Claude, AgentKind::Antigravity) => {
                let mut args = Vec::new();
                if let Some(p) = &req.prompt {
                    args.push("--prompt-interactive".into());
                    args.push(p.clone());
                }
                (self.cfg.agy_bin.clone(), args)
            }
            (SessionKind::Claude, AgentKind::Claude) => {
                let mut args = vec![
                    "--plugin-dir".to_string(),
                    self.paths.plugin().to_string_lossy().into_owned(),
                ];
                if let Some(t) = &req.title {
                    // One argument: a title that starts with `-` is never read as an option.
                    args.push(format!("--name={t}"));
                }
                if let Some(p) = &req.prompt {
                    args.push("--".into());
                    args.push(p.clone());
                }
                (self.cfg.claude_bin.clone(), args)
            }
            (SessionKind::Shell, _) => crate::os::login_shell(),
        };
        let program = match program_file {
            Some(file) => file.to_string_lossy().into_owned(),
            None => program,
        };
        let spec = SpawnSpec {
            program,
            args,
            cwd: cwd.clone(),
            env,
            cols: req.cols.unwrap_or(120),
            rows: req.rows.unwrap_or(32),
        };
        let coalesce = self.cfg.timings.coalesce;
        // The program may run its first hook before this function has registered the session; the
        // hook's request waits for it (see `wait_pending`).
        lock(&self.pending).insert(id, Arc::new(Notify::new()));
        let spawned = tokio::task::spawn_blocking(move || Pty::spawn(spec, coalesce))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))
            .and_then(|r| r.map_err(|e| ApiError::internal(format!("cannot start the session: {e}"))));
        let (pty, exit_rx) = match spawned {
            Ok(p) => p,
            Err(e) => {
                if let Some(n) = lock(&self.pending).remove(&id) {
                    n.notify_waiters();
                }
                return Err(e);
            }
        };

        let info = SessionInfo {
            id,
            name,
            machine: self.machine_id,
            kind: req.kind,
            status: match req.kind {
                SessionKind::Claude => SessionStatus::Starting,
                SessionKind::Shell => SessionStatus::Idle,
            },
            title: req.title.clone(),
            folder: display,
            branch,
            created_at: util::now_ms(),
            cols: 0,
            rows: 0,
            external: false,
            agent: match req.kind {
                SessionKind::Claude => agent.wire(),
                SessionKind::Shell => None,
            },
        };
        let (cols, rows) = pty.size();
        let info = SessionInfo { cols, rows, ..info };
        let session = Arc::new(Session {
            id,
            workspace: req.ws,
            token,
            kind: req.kind,
            agent,
            pty,
            standing: req.standing,
            meta: Mutex::new(Meta::new(info.clone(), agent)),
            mail_notify: Notify::new(),
        });
        {
            // The map entry and the record under the state lock: a hook that arrives now waits for
            // this lock in `set_status` and then finds both.
            let mut st = self.state();
            lock(&self.sessions).insert(id, session.clone());
            if let Some(ws) = st.workspaces.get_mut(&req.ws) {
                ws.sessions.push(SessionRec {
                    info: lock(&session.meta).info.clone(),
                    cwd,
                    task: req.task,
                    standing: Some(req.standing),
                    claude_pid: None,
                    left: false,
                    ended_by_restart: false,
                    ended_at: None,
                });
                ws.trim_sessions();
                self.save(ws, Save::Sessions);
                self.publish_sessions(ws);
            }
        }
        if let Some(n) = lock(&self.pending).remove(&id) {
            n.notify_waiters();
        }
        let me = self.clone();
        let s = session.clone();
        tokio::spawn(async move {
            let info = exit_rx.await.unwrap_or(ExitInfo {
                code: 0,
                signal: None,
            });
            me.on_exit(&s, info).await;
        });
        Ok(session)
    }

    /// A session name: unique among this machine's sessions; automatic names (`<prefix><n>`) are never
    /// reused.
    fn pick_name(&self, prefix: &str, wanted: Option<&str>) -> ApiResult<String> {
        let st = self.state();
        let all: Vec<&SessionRec> = st.workspaces.values().flat_map(|w| w.sessions.iter()).collect();
        match wanted {
            Some(n) => {
                if all
                    .iter()
                    .any(|r| r.info.name == n && r.info.status != SessionStatus::Exited)
                {
                    return Err(ApiError::conflict(format!(
                        "a session named {n:?} already runs on this machine"
                    )));
                }
                Ok(n.to_string())
            }
            None => {
                let max = all
                    .iter()
                    .filter_map(|r| r.info.name.strip_prefix(prefix)?.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                Ok(format!("{prefix}{}", max + 1))
            }
        }
    }

    /// The workspace a registering Claude Code belongs to and the folder name shown for it: the
    /// workspace asked for; else the one whose folder or worktrees folder holds `cwd` (the deepest
    /// folder wins); else, with `fallback`, the only workspace of this machine.
    fn place_of(
        &self,
        wanted: Option<WorkspaceId>,
        cwd: &std::path::Path,
        fallback: bool,
    ) -> ApiResult<(WorkspaceId, String)> {
        let st = self.state();
        // (workspace, folder, the name shown) of every workspace that holds `cwd`.
        let mut holding: Vec<(WorkspaceId, usize, String)> = Vec::new();
        for (id, ws) in &st.workspaces {
            let folder = crate::os::canonicalize(&ws.meta.folder).unwrap_or_else(|_| ws.meta.folder.clone());
            if cwd.starts_with(&folder) {
                holding.push((*id, folder.components().count(), ws.folder_name()));
                continue;
            }
            let trees = worktree::worktrees_dir(&folder);
            if let Ok(rest) = cwd.strip_prefix(&trees)
                && let Some(first) = rest.components().next()
            {
                let name = first.as_os_str().to_string_lossy().into_owned();
                holding.push((*id, trees.components().count() + 1, name));
            }
        }
        let outside = || {
            let n = cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "folder".to_string());
            match clean_line("the folder", &n, smurg_proto::types::MAX_FOLDER_CHARS) {
                Ok(()) => n,
                Err(_) => "folder".to_string(),
            }
        };
        match wanted {
            Some(w) => {
                if !st.workspaces.contains_key(&w) {
                    return Err(ApiError::not_found("no such workspace"));
                }
                let shown = holding
                    .iter()
                    .find(|(id, _, _)| *id == w)
                    .map(|(_, _, n)| n.clone())
                    .unwrap_or_else(outside);
                Ok((w, shown))
            }
            None => {
                if let Some((id, _, n)) = holding.iter().max_by_key(|(_, depth, _)| *depth) {
                    return Ok((*id, n.clone()));
                }
                if !fallback {
                    return Err(ApiError::not_found(NO_WORKSPACE_HERE));
                }
                let mut ids = st.workspaces.keys();
                match (ids.next(), ids.next()) {
                    (Some(id), None) => Ok((*id, outside())),
                    (None, _) => Err(ApiError::not_found(
                        "this machine has no workspace: its person creates or joins one first (`smurg workspace create <folder>`)",
                    )),
                    _ => Err(ApiError::bad(format!(
                        "{} is in no workspace folder of this machine, and there are several workspaces: pass --workspace <id> ({})",
                        cwd.display(),
                        st.workspaces
                            .iter()
                            .map(|(id, w)| format!("{id} {:?}", w.meta.name))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))),
                }
            }
        }
    }

    /// `session.register`: a Claude Code that its person started becomes an agent of a workspace. smurg
    /// has no terminal of it: it is told about mail through its hooks (the `Stop` answer and
    /// `session.wait`), its status comes from its hooks, and it ends when its process does
    /// ([`crate::wake`]) or leaves. The link file in `run/external/` lets `smurg` inside that Claude
    /// Code find the session.
    pub(crate) async fn register_external(
        self: &Arc<Self>,
        p: SessionRegisterParams,
    ) -> ApiResult<SessionRegisterResult> {
        if let Some(n) = &p.name {
            validate_name(n).map_err(|_| {
                ApiError::bad(format!(
                    "{n:?} is not a valid session name (1 to 64 of A-Z a-z 0-9 . _ -)"
                ))
            })?;
        }
        if let Some(t) = &p.title {
            clean_line("the title", t, MAX_LINE_CHARS)?;
        }
        let agent = AgentKind::or_claude(p.agent);
        if p.claude_pid <= 1 {
            return Err(ApiError::bad(format!(
                "not the process id of a {}",
                agent.label()
            )));
        }
        // The agent's own session id names its second link file (Codex, Antigravity): one that names
        // no file is refused, so a link is never written somewhere else. Claude Code is found by its
        // process id alone.
        let agent_session = match (agent, p.agent_session.as_deref()) {
            (AgentKind::Claude, _) | (_, None) => None,
            (_, Some(id)) => {
                if smurg_proto::local::agent_link_name(agent, id).is_none() {
                    return Err(ApiError::bad(format!(
                        "{:?} is not a session id of {}",
                        crate::util::first_line(id, 80),
                        agent.label()
                    )));
                }
                Some(id.to_string())
            }
        };
        let cwd = crate::os::canonicalize(&p.cwd)
            .ok()
            .filter(|c| c.is_dir())
            .ok_or_else(|| ApiError::bad(format!("the folder {:?} does not exist", p.cwd)))?;

        // Two registers of one Claude Code at the same time (the plugin and `smurg setup`) give one
        // session: the second waits until the first is done, then finds its session below.
        let _guard = self.registering_guard(p.claude_pid).await.ok_or_else(|| {
            ApiError::unavailable(format!(
                "this {} is being registered right now: try again",
                agent.label()
            ))
        })?;
        if !self.cfg.timings.register_hold.is_zero() {
            tokio::time::sleep(self.cfg.timings.register_hold).await;
        }
        // This Claude Code is registered already: the same session again.
        let same = self
            .all_sessions()
            .into_iter()
            .find(|s| s.pty.is_detached() && !s.pty.has_exited() && s.pty.pid() == Some(p.claude_pid));
        if let Some(s) = same {
            let info = s.info();
            if p.name.as_ref().is_some_and(|n| n != &info.name)
                || p.workspace.is_some_and(|w| w != s.workspace)
            {
                return Err(ApiError::conflict(format!(
                    "this {} is registered already as {:?}: run `smurg session leave` first",
                    s.agent.label(),
                    info.name
                )));
            }
            // The same process in another conversation of its own (`/new`, a resume): the same smurg
            // session, found by the new id from now on.
            if let Some(id) = &agent_session {
                self.learn_agent_session(&s, id);
            }
            return Ok(SessionRegisterResult {
                address: self.address_text(&s.workspace, &info.name),
                session: info,
                workspace: s.workspace,
                created: false,
            });
        }

        // The process of a session smurg started is that session, never a second one (a conversation of
        // Codex's shared background server could be taken for it, section 7b).
        if self
            .all_sessions()
            .iter()
            .any(|s| !s.pty.is_detached() && !s.pty.has_exited() && s.pty.pid() == Some(p.claude_pid))
        {
            return Err(ApiError::conflict(format!(
                "the process {} is a session smurg started: it is an agent already",
                p.claude_pid
            )));
        }
        let (pty, exit_rx) = Pty::detached(p.claude_pid);
        if !pty.detached_process_lives() {
            return Err(ApiError::bad(format!(
                "no process {} of this user runs: `smurg session register` is run inside a {}",
                p.claude_pid,
                agent.label()
            )));
        }
        // Registered before by this Claude Code (the daemon restarted since, which emptied the link
        // files): its earlier name, and for a register by hand its earlier workspace, unless given.
        let earlier = if p.name.is_none() {
            self.earlier_registration(p.claude_pid)
        } else {
            None
        };
        let wanted = match (&earlier, p.workspace) {
            (Some((_, w)), None) if !p.auto => Some(*w),
            _ => p.workspace,
        };
        let (ws_id, display) = self.place_of(wanted, &cwd, !p.auto)?;
        if p.auto {
            self.may_register_by_itself(&p, ws_id)?;
        }
        let again = earlier.filter(|(_, w)| *w == ws_id).map(|(n, _)| n);
        {
            let live = self
                .all_sessions()
                .iter()
                .filter(|s| s.workspace == ws_id && !s.pty.has_exited())
                .count();
            if live >= MAX_LIVE_SESSIONS {
                return Err(ApiError::conflict(format!(
                    "{live} sessions run in this workspace on this machine (at most {MAX_LIVE_SESSIONS}): close some first"
                )));
            }
        }
        let branch = worktree::current_branch(&cwd).await;
        let id = SessionId::from_random_bytes(util::random8()?);
        let token = util::random_hex(32)?;
        let name = self.pick_name(agent.name_prefix(), p.name.as_deref().or(again.as_deref()))?;
        let info = SessionInfo {
            id,
            name: name.clone(),
            machine: self.machine_id,
            kind: SessionKind::Claude,
            // It registers from a tool call: it is in a turn. The plugin's hook registers it between
            // turns (`auto`): idle, so that mail wakes it at once.
            status: if p.auto {
                SessionStatus::Idle
            } else {
                SessionStatus::Working
            },
            title: p.title.clone(),
            folder: display,
            branch,
            created_at: util::now_ms(),
            cols: 80,
            rows: 24,
            external: true,
            agent: agent.wire(),
        };
        let link = ExternalLink {
            session: id,
            token: token.clone(),
            workspace: ws_id,
        };
        let mut bytes = serde_json::to_vec(&link).map_err(|e| ApiError::internal(e.to_string()))?;
        bytes.push(b'\n');
        let agent_link = agent_session
            .as_deref()
            .and_then(|id| self.paths.agent_link(agent, id));
        for path in std::iter::once(self.paths.external_link(p.claude_pid)).chain(agent_link.clone()) {
            self.persist
                .write_now(path, bytes.clone())
                .await
                .map_err(|e| ApiError::internal(format!("cannot write the session's link file: {e}")))?;
        }
        let mut meta = Meta::new(info.clone(), agent);
        // Only the plugin's hooks register with `auto`: Claude Code's `hook wait` waits next; Codex
        // and Antigravity register from a hook between or at the start of turns.
        meta.waited = p.auto;
        meta.agent_session = agent_session;
        let session = Arc::new(Session {
            id,
            workspace: ws_id,
            token,
            kind: SessionKind::Claude,
            agent,
            pty,
            // A registered agent is the owner's own; nothing is carried over from earlier records.
            standing: Standing::Owner,
            meta: Mutex::new(meta),
            mail_notify: Notify::new(),
        });
        let registered = {
            let mut st = self.state();
            match st.workspaces.get_mut(&ws_id) {
                Some(ws) => {
                    lock(&self.sessions).insert(id, session.clone());
                    ws.sessions.push(SessionRec {
                        info: info.clone(),
                        cwd,
                        task: None,
                        standing: Some(Standing::Owner),
                        claude_pid: Some(p.claude_pid),
                        left: false,
                        ended_by_restart: false,
                        ended_at: None,
                    });
                    ws.trim_sessions();
                    self.save(ws, Save::Sessions);
                    self.publish_sessions(ws);
                    true
                }
                None => false,
            }
        };
        if !registered {
            let _ = std::fs::remove_file(self.paths.external_link(p.claude_pid));
            if let Some(l) = &agent_link {
                let _ = std::fs::remove_file(l);
            }
            return Err(ApiError::not_found("no such workspace"));
        }
        // It joined again (only an explicit register gets here after a leave).
        let _ = std::fs::remove_file(self.paths.left_marker(p.claude_pid));
        let me = self.clone();
        let s = session.clone();
        tokio::spawn(async move {
            let info = exit_rx.await.unwrap_or(ExitInfo {
                code: 0,
                signal: None,
            });
            me.on_exit(&s, info).await;
        });
        Ok(SessionRegisterResult {
            address: self.address_text(&ws_id, &name),
            session: info,
            workspace: ws_id,
            created: true,
        })
    }

    /// The name and workspace of the newest record of a Claude Code process that registered before,
    /// when that record ended because the daemon started again and that name is not taken by a live
    /// session now (see [`earlier_in`]).
    fn earlier_registration(&self, claude_pid: u32) -> Option<(String, WorkspaceId)> {
        let st = self.state();
        let recs: Vec<(WorkspaceId, &SessionRec)> = st
            .workspaces
            .iter()
            .flat_map(|(id, w)| w.sessions.iter().map(move |r| (*id, r)))
            .collect();
        earlier_in(&recs, claude_pid)
    }

    /// The guards of a Claude Code that the plugin registers by itself (section 7a): the machine's
    /// `auto_register` is on, this Claude Code did not leave (its newest record, or the mark in
    /// `run/left/`), and (unless the workspace was named, as
    /// in a register again after a restart) the workspace's folder is not the home folder and does
    /// not hold it.
    fn may_register_by_itself(&self, p: &SessionRegisterParams, ws: WorkspaceId) -> ApiResult<()> {
        if !self.settings().auto_register {
            return Err(ApiError::conflict("auto-register is off on this machine"));
        }
        let (left, folder) = {
            let st = self.state();
            let newest = st
                .workspaces
                .values()
                .flat_map(|w| w.sessions.iter())
                .filter(|r| r.claude_pid == Some(p.claude_pid))
                .max_by_key(|r| r.info.created_at);
            (
                newest.is_some_and(|r| r.left),
                st.workspaces.get(&ws).map(|w| w.meta.folder.clone()),
            )
        };
        // The file system is read without the state lock. The mark of `run/left/` stays while that
        // Claude Code runs, also when its record was trimmed away or the daemon restarted.
        if left || self.paths.left_marker(p.claude_pid).exists() {
            return Err(ApiError::conflict(format!(
                "this {} left the workspace: smurg session register joins it again",
                AgentKind::or_claude(p.agent).label()
            )));
        }
        if p.workspace.is_none() {
            let home = self.cfg.home_dir.clone().or_else(crate::util::home_dir);
            if let (Some(home), Some(folder)) = (home, folder)
                && crate::util::holds_home(&folder, &home)
            {
                return Err(ApiError::not_found(NO_WORKSPACE_HERE));
            }
        }
        Ok(())
    }

    /// Marks a Claude Code process id as being registered. When another register of it runs, waits
    /// (every 50 ms, at most `register_wait`, 5 s) until that one is done; `None` when it still runs
    /// after that.
    async fn registering_guard(&self, pid: u32) -> Option<Registering<'_>> {
        let deadline = Instant::now() + self.cfg.timings.register_wait;
        loop {
            if lock(&self.registering).insert(pid) {
                return Some(Registering { daemon: self, pid });
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// True when smurg cannot wake this live session: a registered Claude Code (no terminal to type
    /// the note into) from which no hook and no `session.wait` ever came (it has not loaded the
    /// plugin). A Claude Code registered by the plugin's `hook wait`, or registered again after a
    /// restart, has sent only `session.wait` so far: that is the part that wakes it.
    ///
    /// Section 7b: a registered Antigravity is never woken while it is idle (no hook waits and no
    /// command reaches it from outside), and a registered Codex only by its thread id (`codex queue`).
    pub(crate) fn cannot_wake(&self, sid: &SessionId) -> bool {
        self.session(sid).is_some_and(|s| {
            let m = lock(&s.meta);
            if !s.pty.is_detached() || s.pty.has_exited() {
                return false;
            }
            match s.agent {
                AgentKind::Claude => m.last_hook.is_none() && !m.waited,
                AgentKind::Codex => m.agent_session.is_none(),
                AgentKind::Antigravity => true,
            }
        })
    }

    /// The agent's own session id that a hook or a register named (Codex, Antigravity): kept for the
    /// wake (`codex queue --thread`), and for a registered session its second link file is written
    /// under the new id and the old one removed. The same id, an id that names no file, or Claude Code:
    /// nothing changes.
    pub(crate) fn learn_agent_session(&self, s: &Session, id: &str) {
        if s.agent == AgentKind::Claude || s.pty.has_exited() {
            return;
        }
        let Some(new_link) = self.paths.agent_link(s.agent, id) else {
            return;
        };
        let old = {
            let mut m = lock(&s.meta);
            if m.agent_session.as_deref() == Some(id) {
                return;
            }
            // A new conversation knows nothing of a note that failed in the old one.
            m.queue_failed = None;
            m.agent_session.replace(id.to_string())
        };
        if !s.pty.is_detached() {
            return;
        }
        if let Some(old) = old.as_deref().and_then(|o| self.paths.agent_link(s.agent, o)) {
            self.persist.remove(old);
        }
        let link = ExternalLink {
            session: s.id,
            token: s.token.clone(),
            workspace: s.workspace,
        };
        if let Ok(mut bytes) = serde_json::to_vec(&link) {
            bytes.push(b'\n');
            self.persist.write(new_link, bytes);
        }
    }

    /// `<machine>/<session>` of a local session, as text.
    pub(crate) fn address_text(&self, ws: &WorkspaceId, name: &str) -> String {
        format!("{}/{name}", self.name_in_ws(ws))
    }

    /// `session.wait`: answers once the wake engine finds this registered session idle with mail it
    /// was not told about (the number of unread messages) or with prompts of its owner (their texts,
    /// for a caller that asked for them); with nothing when a newer `session.wait` of the session took
    /// over, the session ended or the caller went away. A session with a terminal gets nothing at once
    /// (the note is typed there). While the daemon stops (`smurg stop`), the session's end answers
    /// `unavailable` instead, so the plugin's hook registers its Claude Code again with the next
    /// daemon.
    pub(crate) async fn session_wait(
        &self,
        s: &Arc<Session>,
        p: SessionWaitParams,
        mut closed: watch::Receiver<bool>,
    ) -> ApiResult<SessionWaitResult> {
        if !s.pty.is_detached() || s.pty.has_exited() {
            return Ok(SessionWaitResult::default());
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut m = lock(&s.meta);
            m.waited = true;
            if let Some(path) = p
                .transcript_path
                .as_deref()
                .and_then(crate::transcript::acceptable)
            {
                m.transcript = Some(path);
            }
            let new = Waker {
                tx,
                prompts: p.prompts,
                note: p.note,
            };
            if let Some(old) = m.waker.replace(new) {
                let _ = old.tx.send(SessionWaitResult::default());
            }
        }
        self.poke_wake();
        let stopping = || *self.shutdown.borrow();
        tokio::select! {
            r = rx => match r {
                Ok(w) => Ok(w),
                Err(_) if stopping() => Err(ApiError::unavailable("the daemon stops")),
                Err(_) => Ok(SessionWaitResult::default()),
            },
            _ = async {
                while !*closed.borrow() {
                    if closed.changed().await.is_err() {
                        break;
                    }
                }
            } => if stopping() { Err(ApiError::unavailable("the daemon stops")) } else { Ok(SessionWaitResult::default()) },
        }
    }

    /// A session of this machine that is a registered one, for `session.transcript` and
    /// `session.prompt`.
    fn registered(&self, id: &SessionId) -> ApiResult<Arc<Session>> {
        let s = self
            .session(id)
            .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
        if !s.pty.is_detached() {
            return Err(ApiError::conflict(
                "smurg started this session and has its terminal: watch it and type into it there (session.attach, session.input)",
            ));
        }
        Ok(s)
    }

    /// `session.transcript`: what a registered session said and did after the caller's cursor, read
    /// from the conversation file its hooks named, and its owner's prompts.
    pub(crate) async fn session_transcript(
        &self,
        p: SessionTranscriptParams,
    ) -> ApiResult<SessionTranscriptResult> {
        let s = self.registered(&p.session)?;
        let agent = s.agent;
        let (path, prompts, listens) = {
            let m = lock(&s.meta);
            (m.transcript.clone(), m.prompts.clone(), m.listens())
        };
        let mut out = match path {
            None => SessionTranscriptResult::default(),
            Some(path) => {
                let after = p.after;
                let read = tokio::task::spawn_blocking(move || {
                    crate::transcript::read(agent, &path, after.as_ref())
                })
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
                read.map_err(|e| {
                    ApiError::unavailable(format!(
                        "the conversation file of this {} cannot be read ({})",
                        agent.label(),
                        e.kind()
                    ))
                })?
            }
        };
        out.prompts = prompts;
        out.listens = listens;
        Ok(out)
    }

    /// True when a member (not this machine's owner) may write prompts to the registered sessions of a
    /// workspace here now: `share_conversations` is on, they are in the roster, and their grant has the
    /// role `agent` (section 7a).
    pub(crate) fn may_prompt(&self, w: &Ws, user: &UserId) -> bool {
        self.settings().share_conversations
            && w.roster.member(user).is_some()
            && self.grant_of(w, user).allows(Capability::Type)
    }

    /// `session.prompt`: a prompt for a registered session, of the owner (`from: None`) or of a member
    /// a peer request names (checked there). It is handed over by the wake engine when the session is
    /// idle (the answer to its `session.wait`), or in the answer to its next `Stop` hook; never typed
    /// anywhere.
    pub(crate) fn session_prompt(
        &self,
        id: &SessionId,
        text: &str,
        from: Option<PromptAuthor>,
    ) -> ApiResult<SessionPromptResult> {
        let s = self.registered(id)?;
        if s.pty.has_exited() {
            return Err(ApiError::conflict("the session has exited"));
        }
        // Text only: line ends as `\n`, no other control characters.
        let text: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::bad("the prompt is empty"));
        }
        if text.len() > PROMPT_MAX_BYTES {
            return Err(ApiError::bad(format!(
                "the prompt is {} bytes long (at most {PROMPT_MAX_BYTES})",
                text.len()
            )));
        }
        let out = {
            let mut m = lock(&s.meta);
            let waiting = m.prompts.iter().filter(|p| p.delivered_ms.is_none()).count();
            if waiting >= PROMPT_QUEUE_MAX {
                return Err(ApiError::conflict(format!(
                    "{waiting} prompts wait for this {} already (at most {PROMPT_QUEUE_MAX}): it takes them when its turn ends",
                    s.agent.label()
                )));
            }
            m.last_prompt += 1;
            let id = m.last_prompt;
            m.prompts.push(AppPrompt {
                id,
                text: text.to_string(),
                at_ms: util::now_ms(),
                delivered_ms: None,
                from,
            });
            // The oldest that were handed over go first; those that wait all stay.
            while m.prompts.len() > PROMPT_KEEP {
                match m.prompts.iter().position(|p| p.delivered_ms.is_some()) {
                    Some(i) => {
                        m.prompts.remove(i);
                    }
                    None => break,
                }
            }
            m.prompts_now()
        };
        self.poke_wake();
        Ok(out)
    }

    /// `session.prompt.drop`: takes back a prompt that still waits. `by` is the member who asks over
    /// the peer channel (`None`: the owner, who may take back any): a member takes back only their own.
    pub(crate) fn session_prompt_drop(
        &self,
        id: &SessionId,
        prompt: u64,
        by: Option<&UserId>,
    ) -> ApiResult<SessionPromptResult> {
        let s = self.registered(id)?;
        let mut m = lock(&s.meta);
        let Some(i) = m.prompts.iter().position(|p| p.id == prompt) else {
            return Err(ApiError::not_found("no such prompt of this session"));
        };
        if let Some(by) = by
            && m.prompts
                .get(i)
                .and_then(|p| p.from.as_ref())
                .is_none_or(|a| &a.user_id != by)
        {
            return Err(ApiError::new(
                smurg_proto::ErrorCode::Forbidden,
                "only who wrote a prompt, or the owner of this computer, can take it back",
            ));
        }
        if m.prompts.get(i).is_some_and(|p| p.delivered_ms.is_some()) {
            return Err(ApiError::conflict(format!(
                "this prompt was handed to the {} already",
                s.agent.label()
            )));
        }
        m.prompts.remove(i);
        Ok(m.prompts_now())
    }

    /// The agents whose command this daemon finds (section 7b), in the order of [`AgentKind::ALL`].
    pub(crate) fn agents_found(&self) -> Vec<AgentKind> {
        let path = self.session_path();
        AgentKind::ALL
            .into_iter()
            .filter(|a| find_program(self.cfg.agent_bin(*a), &path).is_some())
            .collect()
    }

    /// The agent a session starts with when none is asked for (section 7b): the machine's
    /// `default_agent`, else the first found of Claude Code, Codex and Antigravity, else Claude Code
    /// (whose start then says that it is not found).
    pub(crate) fn default_agent(&self) -> AgentKind {
        if let Some(a) = self.settings().default_agent {
            return a;
        }
        self.agents_found().first().copied().unwrap_or(AgentKind::Claude)
    }

    /// The environment of a command the daemon runs for an agent (`codex queue`): what a session gets
    /// ([`session_env`]) without smurg's session variables. `CODEX_HOME` and the provider settings come
    /// from the daemon's own environment.
    pub(crate) fn agent_command_env(&self) -> Vec<(String, String)> {
        std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, v)| !crate::config::is_child_env(k, v) && !k.starts_with("SMURG_"))
            .filter(|(k, _)| !crate::os::same_variable(k, "PATH"))
            .chain(std::iter::once(("PATH".to_string(), self.session_path())))
            .collect()
    }

    /// The `PATH` of every session: the folder of this `smurg` first (so that `smurg` inside a session is this
    /// one), then the daemon's own `PATH`.
    fn session_path(&self) -> String {
        let exe_dir = self
            .cfg
            .smurg_exe
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sep = crate::os::PATH_SEPARATOR;
        match std::env::var("PATH") {
            Ok(p) if !p.is_empty() => format!("{exe_dir}{sep}{p}"),
            _ if cfg!(windows) => exe_dir,
            _ => format!("{exe_dir}:/usr/local/bin:/usr/bin:/bin"),
        }
    }

    async fn on_exit(self: &Arc<Self>, s: &Arc<Session>, _info: ExitInfo) {
        s.pty.close_input();
        if s.pty.is_detached() {
            if let Some(pid) = s.pty.pid() {
                let _ = std::fs::remove_file(self.paths.external_link(pid));
            }
            // A `session.wait` of it ends with nothing.
            let id = {
                let mut m = lock(&s.meta);
                m.waker.take();
                m.agent_session.clone()
            };
            // Through the writer, after a write of it that may still wait there.
            if let Some(link) = id.as_deref().and_then(|id| self.paths.agent_link(s.agent, id)) {
                self.persist.remove(link);
            }
        }
        // A registered session that ends because the daemon stops ended by the restart (A9).
        let by_restart = s.pty.is_detached() && self.closing.load(std::sync::atomic::Ordering::SeqCst);
        {
            let mut st = self.state();
            lock(&s.meta).info.status = SessionStatus::Exited;
            if let Some(ws) = st.workspaces.get_mut(&s.workspace) {
                update_record(ws, s);
                if let Some(r) = ws.sessions.iter_mut().find(|r| r.info.id == s.id) {
                    r.ended_at = Some(crate::util::now_ms());
                    r.ended_by_restart |= by_restart;
                }
                take_status_item(ws, s);
                self.save(ws, Save::Sessions);
                self.save(ws, Save::Inbox);
                self.publish_sessions(ws);
                self.publish_inbox(ws);
            }
        }
        s.mail_notify.notify_waiters();
        self.session_gone(s.workspace, s.id).await;
    }

    /// Applies a status (not after `exited`), updating the record, the inbox item and the events.
    pub(crate) fn set_status(&self, s: &Session, status: SessionStatus) {
        let mut st = self.state();
        let Some(ws) = st.workspaces.get_mut(&s.workspace) else {
            return;
        };
        let (changed, old) = {
            let mut m = lock(&s.meta);
            let old = m.info.status;
            // The turn goes on: a dialog was answered. Text typed at another time may still be in the
            // prompt (a person types ahead while the agent works) and stays a draft.
            if status == SessionStatus::Working && m.draft == Draft::Dialog {
                m.draft = Draft::None;
            }
            if old == SessionStatus::Exited || old == status {
                (false, old)
            } else {
                m.info.status = status;
                (true, old)
            }
        };
        if !changed {
            return;
        }
        update_record(ws, s);
        let mut inbox_changed = false;
        if matches!(old, SessionStatus::Starting | SessionStatus::Waiting) {
            inbox_changed |= take_status_item(ws, s);
        }
        if status == SessionStatus::Waiting {
            inbox_changed |= add_status_item(ws, s);
        }
        self.save(ws, Save::Sessions);
        self.publish_sessions(ws);
        if inbox_changed {
            self.save(ws, Save::Inbox);
            self.publish_inbox(ws);
        }
    }

    /// A session that is still `starting` after the configured time gets an inbox item (section 7).
    pub(crate) fn note_slow_start(&self, s: &Session) {
        let mut st = self.state();
        let Some(ws) = st.workspaces.get_mut(&s.workspace) else {
            return;
        };
        if add_status_item(ws, s) {
            self.save(ws, Save::Inbox);
            self.publish_inbox(ws);
        }
    }

    /// The `hook` op: the status machine of section 7 and the `Stop` wake (section 8 b).
    pub(crate) fn hook(&self, s: &Arc<Session>, p: HookParams) -> HookResult {
        if s.kind != SessionKind::Claude {
            return HookResult::default();
        }
        let ty = p.payload.notification_type.as_deref();
        let source = p.payload.source.as_deref();
        let status = match p.event {
            // A compaction runs inside a turn: the status stays what it is.
            HookEvent::SessionStart if source == Some("compact") => None,
            HookEvent::SessionStart | HookEvent::Stop => Some(SessionStatus::Idle),
            HookEvent::UserPromptSubmit | HookEvent::PreToolUse | HookEvent::PostToolUse => {
                Some(SessionStatus::Working)
            }
            HookEvent::PermissionRequest => Some(SessionStatus::Waiting),
            HookEvent::Notification => match ty {
                Some("idle_prompt") => Some(SessionStatus::Idle),
                Some("permission_prompt" | "elicitation_dialog" | "agent_needs_input") => {
                    Some(SessionStatus::Waiting)
                }
                _ => None,
            },
            HookEvent::SessionEnd => None,
        };
        if let Some(id) = p.payload.claude_session_id.as_deref() {
            self.learn_agent_session(s, id);
        }
        {
            let mut m = lock(&s.meta);
            m.last_hook = Some(p.event);
            m.last_active = Instant::now();
            if s.pty.is_detached()
                && let Some(path) = p
                    .payload
                    .transcript_path
                    .as_deref()
                    .and_then(crate::transcript::acceptable)
            {
                m.transcript = Some(path);
            }
            if p.event == HookEvent::UserPromptSubmit {
                m.draft = Draft::None;
            }
            // The program has just started (or cleared) its conversation and the last key was Enter: a
            // question before the start was answered (the folder trust question), nothing is in the prompt.
            if p.event == HookEvent::SessionStart
                && matches!(source, Some("clear" | "startup" | "resume") | None)
                && m.enter_last
            {
                m.draft = Draft::None;
            }
            // A new or cleared conversation knows nothing of earlier wakes.
            if p.event == HookEvent::SessionStart
                && matches!(source, Some("clear" | "startup" | "resume") | None)
            {
                m.woken_for.clear();
            }
        }
        if p.event != HookEvent::Stop {
            if let Some(st) = status {
                self.set_status(s, st);
            }
            return HookResult::default();
        }
        let active = p.payload.stop_hook_active.unwrap_or(false);
        // What the answer to this `Stop` says: the owner's prompts that wait (a registered session),
        // and the mail the session was not told about.
        let (prompts, unread, ended) = {
            let st = self.state();
            let Some(ws) = st.workspaces.get(&s.workspace) else {
                return HookResult::default();
            };
            let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
            let mut m = lock(&s.meta);
            let prompts = if s.pty.is_detached() {
                m.waiting_prompts(|u| self.may_prompt(ws, u))
            } else {
                Vec::new()
            };
            m.hand_over(&ids_of(&prompts));
            let told = active && unread.iter().all(|id| m.woken_for.contains_key(id));
            let tell = if unread.is_empty() || told {
                0
            } else {
                unread.len()
            };
            if tell > 0 {
                // Told at this Stop: if the answer never reached Claude Code and the mail stays unread,
                // the idle note still goes out after `stop_grace`.
                let now = Instant::now();
                for id in &unread {
                    m.woken_for.entry(*id).or_insert(Woken::Stop(now));
                }
            }
            (prompts, tell, unread.is_empty())
        };
        if !prompts.is_empty() {
            // The turn goes on with the prompt.
            self.set_status(s, SessionStatus::Working);
            return HookResult {
                stop_context: Some(note_of(&prompts, unread)),
            };
        }
        self.set_status(s, SessionStatus::Idle);
        if ended {
            // The turn really ends here: a question the agent read and did not answer now waits for
            // somebody else (section 8).
            self.turn_ended(s);
            return HookResult::default();
        }
        if unread == 0 {
            return HookResult::default();
        }
        HookResult {
            stop_context: Some(wake_note(unread)),
        }
    }

    /// Types bytes a person sent (the interface or `smurg attach`).
    pub(crate) fn type_input(&self, s: &Session, bytes: Vec<u8>) -> ApiResult<()> {
        if s.pty.has_exited() {
            return Err(ApiError::conflict("the session has exited"));
        }
        if s.pty.is_detached() {
            return Err(no_terminal());
        }
        {
            let mut m = lock(&s.meta);
            m.last_input = Some(Instant::now());
            match crate::termq::draft_change(&bytes) {
                Some(false) => m.draft = Draft::None,
                Some(true) if m.info.status == SessionStatus::Waiting && m.draft != Draft::Text => {
                    m.draft = Draft::Dialog;
                }
                Some(true) => m.draft = Draft::Text,
                None => {}
            }
            if let Some(enter) = crate::termq::ends_with_enter(&bytes) {
                m.enter_last = enter;
            }
        }
        if s.pty.write(bytes) {
            Ok(())
        } else {
            Err(ApiError::conflict("the session has exited"))
        }
    }

    /// Types into a local session for a peer whose grant allows it (`PeerReq::Input`); counts as a
    /// person typing for the idle-note rule.
    pub fn input_local(&self, session: &SessionId, bytes: Vec<u8>) -> ApiResult<()> {
        let s = self
            .session(session)
            .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
        self.type_input(&s, bytes)
    }

    /// The `Attach` of a local session: the snapshot or tail, and the output that follows.
    pub fn attach_local(
        &self,
        session: &SessionId,
        have_offset: Option<u64>,
    ) -> ApiResult<(SessionInfo, AttachData, broadcast::Receiver<Arc<Chunk>>)> {
        let s = self
            .session(session)
            .ok_or_else(|| ApiError::not_found("no such session on this machine"))?;
        if s.pty.is_detached() {
            return Err(no_terminal());
        }
        let (data, rx) = s.pty.attach(have_offset);
        Ok((s.info(), data, rx))
    }

    /// Sets a terminal's size and announces it (the `sessions` event carries `cols` and `rows`).
    pub(crate) fn resize_session(&self, s: &Session, cols: u16, rows: u16) -> ApiResult<()> {
        if s.pty.is_detached() {
            return Err(no_terminal());
        }
        s.pty.resize(cols, rows)?;
        let (cols, rows) = s.pty.size();
        let mut st = self.state();
        {
            let mut m = lock(&s.meta);
            if m.info.cols == cols && m.info.rows == rows {
                return Ok(());
            }
            m.info.cols = cols;
            m.info.rows = rows;
        }
        if let Some(ws) = st.workspaces.get_mut(&s.workspace) {
            update_record(ws, s);
            self.save(ws, Save::Sessions);
            self.publish_sessions(ws);
        }
        Ok(())
    }

    /// True while a person's typed text is not submitted (tests and diagnostics).
    pub fn session_draft(&self, id: &SessionId) -> Option<bool> {
        self.session(id).map(|s| lock(&s.meta).draft.is_set())
    }

    /// True while a `session.wait` of a registered session is pending: its plugin's hook waits for
    /// mail (tests and diagnostics).
    pub fn session_waits(&self, id: &SessionId) -> Option<bool> {
        self.session(id).map(|s| lock(&s.meta).listens())
    }

    /// Looks a session up in the records of a workspace (live or exited) by name.
    pub(crate) fn find_by_name(ws: &Ws, name: &str) -> Option<SessionId> {
        let live = ws
            .sessions
            .iter()
            .rev()
            .find(|r| r.info.name == name && r.info.status != SessionStatus::Exited);
        live.or_else(|| ws.sessions.iter().rev().find(|r| r.info.name == name))
            .map(|r| r.info.id)
    }
}

/// The answer to watching, typing into or resizing a registered session.
fn no_terminal() -> ApiError {
    ApiError::conflict(
        "this agent was started by its person in a terminal of their own: smurg has no terminal of it to show, type into or resize",
    )
}

/// The earlier name and workspace of the Claude Code `claude_pid` among `recs`: its newest exited
/// record counts only when that session ended because the daemon started again (the restart is the
/// reason to give the name back) and it did not leave. When the daemon saw that Claude Code end, a
/// new Claude Code that reuses its pid gets a new name. `None` too when a live session holds the name.
fn earlier_in(recs: &[(WorkspaceId, &SessionRec)], claude_pid: u32) -> Option<(String, WorkspaceId)> {
    let (ws, rec) = recs
        .iter()
        .filter(|(_, r)| r.claude_pid == Some(claude_pid) && r.info.status == SessionStatus::Exited)
        .max_by_key(|(_, r)| r.info.created_at)?;
    if !rec.ended_by_restart || rec.left {
        return None;
    }
    let taken = recs
        .iter()
        .any(|(_, r)| r.info.name == rec.info.name && r.info.status != SessionStatus::Exited);
    (!taken).then(|| (rec.info.name.clone(), *ws))
}

fn update_record(ws: &mut Ws, s: &Session) {
    let info = lock(&s.meta).info.clone();
    if let Some(r) = ws.sessions.iter_mut().find(|r| r.info.id == s.id) {
        r.info = info;
    }
}

fn add_status_item(ws: &mut Ws, s: &Session) -> bool {
    let mut m = lock(&s.meta);
    if m.status_item.is_some() {
        return false;
    }
    let id = ws.push_item(crate::state::StoredKind::WaitingSession {
        session: m.info.clone(),
    });
    m.status_item = id;
    id.is_some()
}

fn take_status_item(ws: &mut Ws, s: &Session) -> bool {
    let item = lock(&s.meta).status_item.take();
    match item.and_then(|id| ws.inbox_index(&id)) {
        Some(i) => {
            ws.inbox.remove(i);
            true
        }
        None => false,
    }
}

impl Daemon {
    /// Waits (at most 1 s) for a session that is being started, so its first hook is not refused.
    pub(crate) async fn wait_pending(&self, id: &SessionId) {
        if self.session(id).is_some() {
            return;
        }
        let Some(n) = lock(&self.pending).get(id).cloned() else {
            return;
        };
        let notified = n.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.session(id).is_none() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notified).await;
        }
    }

    /// The visible screen of a local session as plain text (diagnostics and tests).
    pub fn session_screen(&self, id: &SessionId) -> Option<String> {
        self.session(id).map(|s| s.pty.screen_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered(name: &str, created_at: u64, status: SessionStatus, by_restart: bool) -> SessionRec {
        SessionRec {
            info: SessionInfo {
                id: SessionId::from_random_bytes([created_at as u8; 8]),
                name: name.into(),
                machine: smurg_proto::ids::MachineId::from_noise_key(&[7; 32]),
                kind: SessionKind::Claude,
                status,
                title: None,
                folder: "w".into(),
                branch: None,
                created_at,
                cols: 80,
                rows: 24,
                external: true,
                agent: None,
            },
            cwd: "/tmp".into(),
            task: None,
            standing: Some(Standing::Owner),
            claude_pid: Some(42),
            left: false,
            ended_by_restart: by_restart,
            ended_at: None,
        }
    }

    /// A9 and D6: a Claude Code gets its earlier name back only when its record ended because the
    /// daemon started again; a new Claude Code that reuses the pid of one the daemon saw end, or of
    /// one that left, gets a new name.
    #[test]
    fn a_name_is_given_again_only_after_a_restart() {
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        let restarted = registered("asker", 1, SessionStatus::Exited, true);
        assert_eq!(earlier_in(&[(ws, &restarted)], 42), Some(("asker".into(), ws)));
        assert_eq!(earlier_in(&[(ws, &restarted)], 43), None);
        // The daemon saw it end: a new Claude Code with the same pid is someone else.
        let ended = registered("asker", 1, SessionStatus::Exited, false);
        assert_eq!(earlier_in(&[(ws, &ended)], 42), None);
        // Registered again after a restart, then ended while the daemon ran: the newest record counts.
        let again = registered("asker", 2, SessionStatus::Exited, false);
        assert_eq!(earlier_in(&[(ws, &restarted), (ws, &again)], 42), None);
        let mut left = registered("asker", 1, SessionStatus::Exited, true);
        left.left = true;
        assert_eq!(earlier_in(&[(ws, &left)], 42), None);
        // A live session holds the name.
        let mut live = registered("asker", 3, SessionStatus::Idle, false);
        live.claude_pid = Some(7);
        assert_eq!(earlier_in(&[(ws, &restarted), (ws, &live)], 42), None);
    }

    #[test]
    fn session_env_is_the_same_for_every_standing() {
        let mut base: Vec<(String, String)> = vec![
            ("ORCA_X".into(), "1".into()),
            ("CLAUDE_CODE_USE_BEDROCK".into(), "1".into()),
            ("GIT_EDITOR".into(), "true".into()),
            ("CLAUDE_CODE_MESSAGING_TOKEN".into(), "x".into()),
            ("SMURG_HOME".into(), "/tmp/h".into()),
            ("SMURG_CLAUDE_BIN".into(), "/tmp/claude".into()),
            ("PATH".into(), "/old".into()),
        ];
        for n in crate::config::CHILD_ENV {
            base.push(((*n).to_string(), "inherited".into()));
        }
        let id = SessionId::from_random_bytes([1; 8]);
        let ws = WorkspaceId::from_random_bytes([2; 16]);
        let env = session_env(
            base.into_iter(),
            "/smurg/bin:/old".into(),
            "/s/run/daemon.sock".into(),
            &id,
            "tok",
            &ws,
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ORCA_X"), Some("1"));
        assert_eq!(get("CLAUDE_CODE_USE_BEDROCK"), Some("1"));
        assert_eq!(get("GIT_EDITOR"), None);
        assert_eq!(get("CLAUDE_CODE_MESSAGING_TOKEN"), None);
        assert_eq!(get("SMURG_HOME"), None);
        assert_eq!(get("SMURG_CLAUDE_BIN"), None);
        assert_eq!(get("PATH"), Some("/smurg/bin:/old"));
        for n in crate::config::CHILD_ENV {
            match *n {
                // smurg sets these itself, with its own values.
                "SMURG_SOCKET" => assert_eq!(get(n), Some("/s/run/daemon.sock")),
                "SMURG_SESSION" => assert_eq!(get(n), Some(id.to_string().as_str())),
                "SMURG_SESSION_TOKEN" => assert_eq!(get(n), Some("tok")),
                "SMURG_WORKSPACE" => assert_eq!(get(n), Some(ws.to_string().as_str())),
                _ => assert_eq!(get(n), None, "{n}"),
            }
        }
        // Every name appears once.
        let mut names: Vec<&str> = env.iter().map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before);
        // A `GIT_EDITOR` a person set stays.
        let kept = session_env(
            vec![("GIT_EDITOR".to_string(), "vim".to_string())].into_iter(),
            String::new(),
            String::new(),
            &id,
            "tok",
            &ws,
        );
        assert!(kept.iter().any(|(n, v)| n == "GIT_EDITOR" && v == "vim"));
    }
}
