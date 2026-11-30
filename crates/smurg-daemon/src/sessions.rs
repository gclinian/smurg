//! Sessions (section 7): starting `claude` and shell sessions on a PTY, their environment, the hook
//! status machine, input, resize, close and exit.

use crate::error::{ApiError, ApiResult};
use crate::pty::{AttachData, Chunk, ExitInfo, Pty, SpawnSpec};
use crate::state::{SessionRec, Ws};
use crate::{Daemon, Save, lock, util, worktree};
use smurg_proto::ids::{InboxItemId, MailId, SessionId, TaskId, WorkspaceId};
use smurg_proto::local::{HookEvent, HookParams, HookResult, wake_note};
use smurg_proto::types::{
    Address, MAX_LINE_CHARS, SessionInfo, SessionKind, SessionStatus, clean_line, validate_name,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{Notify, broadcast};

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

/// A session of this machine.
pub struct Session {
    /// The id.
    pub id: SessionId,
    /// The workspace.
    pub workspace: WorkspaceId,
    pub(crate) token: String,
    /// Claude or shell.
    pub kind: SessionKind,
    /// The terminal.
    pub pty: Arc<Pty>,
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

    pub(crate) fn token_matches(&self, token: &str) -> bool {
        util::secret_eq(&self.token, token)
    }
}

/// What to start.
pub(crate) struct StartReq {
    pub ws: WorkspaceId,
    pub kind: SessionKind,
    pub name: Option<String>,
    pub worktree: Option<String>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub task: Option<TaskId>,
}

/// Inherited variables a parent Claude Code session sets; a nested `claude` must not see them.
const DROP_ENV: &[&str] = &[
    "CLAUDECODE",
    "AI_AGENT",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_SESSION_ID",
];
const DROP_ENV_PREFIX: &[&str] = &["SMURG_", "CLAUDE_AGENT_SDK_", "CLAUDE_PREVIEW_"];

/// The file a program name stands for: a name with a `/` is that path; another name is the first executable
/// file of that name in the directories of `path`.
fn find_program(program: &str, path: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &std::path::Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        let p = std::path::PathBuf::from(program);
        return executable(&p).then_some(p);
    }
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(program))
        .find(|candidate| executable(candidate))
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
        // Said before anything is made (a worktree, a record): a daemon started by a desktop app or a service
        // may not have the `PATH` of the person's terminal.
        if req.kind == SessionKind::Claude {
            let path = self.session_path();
            if find_program(&self.cfg.claude_bin, &path).is_none() {
                return Err(ApiError::not_found(format!(
                    "Claude Code ({:?}) was not found; this daemon's PATH is {path:?}. Install Claude Code, or \
                     restart the daemon where `claude` is on PATH, or with SMURG_CLAUDE_BIN set to its full path",
                    self.cfg.claude_bin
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

        // Name: unique among this machine's sessions; automatic names are never reused.
        let name = {
            let st = self.state();
            let all: Vec<&SessionRec> = st.workspaces.values().flat_map(|w| w.sessions.iter()).collect();
            match &req.name {
                Some(n) => {
                    if all
                        .iter()
                        .any(|r| &r.info.name == n && r.info.status != SessionStatus::Exited)
                    {
                        return Err(ApiError::conflict(format!(
                            "a session named {n:?} already runs on this machine"
                        )));
                    }
                    n.clone()
                }
                None => {
                    let prefix = match req.kind {
                        SessionKind::Claude => "claude-",
                        SessionKind::Shell => "shell-",
                    };
                    let max = all
                        .iter()
                        .filter_map(|r| r.info.name.strip_prefix(prefix)?.parse::<u64>().ok())
                        .max()
                        .unwrap_or(0);
                    format!("{prefix}{}", max + 1)
                }
            }
        };

        let env = self.session_env(&id, &token, &req.ws);
        let (program, args) = match req.kind {
            SessionKind::Claude => {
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
            SessionKind::Shell => {
                let shell = std::env::var("SHELL")
                    .ok()
                    .filter(|s| s.starts_with('/'))
                    .unwrap_or_else(|| "/bin/sh".to_string());
                (shell, vec!["-l".to_string()])
            }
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
        };
        let (cols, rows) = pty.size();
        let info = SessionInfo { cols, rows, ..info };
        let session = Arc::new(Session {
            id,
            workspace: req.ws,
            token,
            kind: req.kind,
            pty,
            meta: Mutex::new(Meta {
                info: info.clone(),
                last_hook: None,
                started: Instant::now(),
                last_input: None,
                woken_for: BTreeMap::new(),
                waiters: 0,
                noting: false,
                status_item: None,
                draft: Draft::None,
                enter_last: false,
            }),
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

    /// The `PATH` of every session: the folder of this `smurg` first (so that `smurg` inside a session is this
    /// one), then the daemon's own `PATH`.
    fn session_path(&self) -> String {
        let exe_dir = self
            .cfg
            .smurg_exe
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::env::var("PATH") {
            Ok(p) if !p.is_empty() => format!("{exe_dir}:{p}"),
            _ => format!("{exe_dir}:/usr/local/bin:/usr/bin:/bin"),
        }
    }

    fn session_env(&self, id: &SessionId, token: &str, ws: &WorkspaceId) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| {
                !DROP_ENV.contains(&k.as_str()) && !DROP_ENV_PREFIX.iter().any(|p| k.starts_with(p))
            })
            .filter(|(k, _)| k != "PATH" && k != "TERM" && k != "COLORTERM")
            .collect();
        env.push(("PATH".into(), self.session_path()));
        env.push(("TERM".into(), "xterm-256color".into()));
        env.push(("COLORTERM".into(), "truecolor".into()));
        env.push((
            "SMURG_SOCKET".into(),
            self.paths.socket().to_string_lossy().into_owned(),
        ));
        env.push(("SMURG_SESSION".into(), id.to_string()));
        env.push(("SMURG_SESSION_TOKEN".into(), token.to_string()));
        env.push(("SMURG_WORKSPACE".into(), ws.to_string()));
        env
    }

    async fn on_exit(self: &Arc<Self>, s: &Arc<Session>, _info: ExitInfo) {
        s.pty.close_input();
        {
            let mut st = self.state();
            lock(&s.meta).info.status = SessionStatus::Exited;
            if let Some(ws) = st.workspaces.get_mut(&s.workspace) {
                update_record(ws, s);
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
        {
            let mut m = lock(&s.meta);
            m.last_hook = Some(p.event);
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
        if let Some(st) = status {
            self.set_status(s, st);
        }
        if p.event != HookEvent::Stop {
            return HookResult::default();
        }
        let active = p.payload.stop_hook_active.unwrap_or(false);
        let st = self.state();
        let Some(ws) = st.workspaces.get(&s.workspace) else {
            return HookResult::default();
        };
        let unread: Vec<MailId> = ws.unread(&s.id).iter().map(|m| m.mail.id).collect();
        if unread.is_empty() {
            // The turn really ends here: a question the agent read and did not answer now waits for
            // somebody else (section 8).
            drop(st);
            self.turn_ended(s);
            return HookResult::default();
        }
        let mut m = lock(&s.meta);
        if active && unread.iter().all(|id| m.woken_for.contains_key(id)) {
            return HookResult::default();
        }
        // Told at this Stop: if the answer never reached Claude Code and the mail stays unread, the
        // idle note still goes out after `stop_grace`.
        let now = Instant::now();
        for id in &unread {
            m.woken_for.entry(*id).or_insert(Woken::Stop(now));
        }
        HookResult {
            stop_context: Some(wake_note(unread.len())),
        }
    }

    /// Types bytes a person sent (the app or `smurg attach`).
    pub(crate) fn type_input(&self, s: &Session, bytes: Vec<u8>) -> ApiResult<()> {
        if s.pty.has_exited() {
            return Err(ApiError::conflict("the session has exited"));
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
        let (data, rx) = s.pty.attach(have_offset);
        Ok((s.info(), data, rx))
    }

    /// Sets a terminal's size and announces it (the `sessions` event carries `cols` and `rows`).
    pub(crate) fn resize_session(&self, s: &Session, cols: u16, rows: u16) -> ApiResult<()> {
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
