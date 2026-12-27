//! `smurg-daemon`: the node daemon of smurg 0.8.0 (docs/design/v0.8.0/DESIGN.md).
//!
//! It owns everything on this machine: the state directory, the local API on the Unix socket (and the
//! WebSocket bridge for the interface in development and tests), the terminals (`claude` and shell sessions),
//! their hooks and status, mail and tasks between agents, grants, the inbox and git worktrees.
//!
//! Between machines (sections 4 to 6): the relay login and the room socket of each workspace
//! (`room`), one Noise channel per pair of machines (`peers`), the serving of a peer's requests with the
//! grant check first (`serve`), invites, joins and removals (`join`). Mail for another machine waits in
//! the outbox ([`state::MailRec::outbox`]) until that machine acknowledges it.

#![forbid(unsafe_code)]

pub mod config;
pub mod error;
pub mod local;
pub mod os;
pub mod persist;
pub mod pty;
pub mod state;
pub mod util;

mod account;
mod api;
mod bridge;
mod files;
mod inbox;
mod join;
mod mail;
pub mod net;
mod own;
mod peercred;
mod peers;
mod plan;
pub mod plugin;
mod remove;
mod room;
mod serve;
mod server;
mod sessions;
mod tasks;
pub mod termq;
mod transcript;
mod wake;
mod worktree;

pub use config::{Config, StatePaths, Timings};
pub use error::{ApiError, ApiResult};
/// The worktrees folder of a workspace folder (the CLI matches a Claude Code's folder by the same rule).
pub use worktree::worktrees_dir;

use crate::state::{
    Credentials, Damaged, LoadedWs, MailKey, NodeConfig, Ws, WsFiles, json_bytes, json_compact,
};
use smurg_proto::ids::TaskId;
use smurg_proto::ids::{MachineId, SessionId, UserId, WorkspaceId};
use smurg_proto::local::{Account, Event, InboxEvent, SessionsEvent, TasksEvent};
use smurg_proto::noise::StaticKeypair;
use smurg_proto::roster::{Machine, Member, Roster, SignedRoster};
use smurg_proto::types::{SessionInfo, Task};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{Notify, broadcast, watch};

pub use sessions::Session;

/// The node daemon.
pub struct Daemon {
    cfg: Config,
    paths: StatePaths,
    keypair: StaticKeypair,
    machine_id: MachineId,
    machine_name: String,
    owner_token: String,
    state: Mutex<State>,
    sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
    pending: Mutex<HashMap<SessionId, Arc<Notify>>>,
    /// The Claude Code process ids a `session.register` is working on: a second register of the same
    /// Claude Code waits until the first is done, then finds its session.
    registering: Mutex<std::collections::HashSet<u32>>,
    /// The machine's settings from `config.json`.
    settings: Mutex<Settings>,
    /// Held while `config.json` is read, changed and written again.
    config_lock: Mutex<()>,
    events: broadcast::Sender<Event>,
    persist: persist::Persister,
    shutdown: watch::Sender<bool>,
    /// Set once every session is closed because the daemon stops: a registered session that ends
    /// then ended by the restart, and its Claude Code gets its name back when it registers again.
    closing: std::sync::atomic::AtomicBool,
    wake: Notify,
    net: room::Net,
    files: files::Files,
    /// The joins this machine offered that wait for the joiner's confirmation (bounded per workspace).
    join_offers: join::JoinOffers,
    default_relay: Option<String>,
    /// `run/daemon.lock`, locked for the daemon's life (one daemon per state directory).
    /// Released by [`DaemonHandle::shutdown`] (tasks may hold the daemon a little longer).
    lock_file: Mutex<Option<std::fs::File>>,
    /// Which file that is, to see when another one took its place ([`Daemon::state_folder`]).
    lock_id: Option<os::FileId>,
}

/// The machine's settings (`config.json`), in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    /// The grant of every member without a grant of their own, in every workspace.
    pub grant_default: smurg_proto::types::Grant,
    /// A Claude Code opened in a workspace folder becomes an agent by itself.
    pub auto_register: bool,
    /// The plugin approves an agent's own messages without Claude Code's question.
    pub approve_messages: bool,
    /// Other members read the conversations of the registered sessions here and, with the role
    /// `agent`, write them prompts (section 7a).
    pub share_conversations: bool,
    /// What this computer lets the other computers of its owner's account do (section 6a).
    pub own_computers: smurg_proto::local::OwnPolicy,
    /// The agent a session starts with when none is asked for, as the owner set it (section 7b).
    pub default_agent: Option<smurg_proto::types::AgentKind>,
}

/// The daemon's in-memory state.
pub(crate) struct State {
    pub credentials: Option<Credentials>,
    pub workspaces: BTreeMap<WorkspaceId, Ws>,
    /// Workspaces whose essential files are damaged: listed in `status`, every op refused.
    pub damaged: BTreeMap<WorkspaceId, Damaged>,
}

/// The message when another daemon holds the state directory.
fn already_running(paths: &StatePaths) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::AddrInUse,
        format!("another smurg daemon is running ({})", paths.socket().display()),
    )
}

/// Takes `run/daemon.lock` (an exclusive `flock`, held for the daemon's life) before anything in the
/// state directory is read or written. Only `run/` itself is made when missing.
fn take_lock(paths: &StatePaths) -> std::io::Result<std::fs::File> {
    util::private_dir(&paths.root)?;
    util::private_dir(&paths.run())?;
    let f = os::private_file(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    )
    .open(paths.lock())?;
    // A lock that is held is tried again for a short time before it means "another daemon". The lock
    // belongs to the open file, and a child process holds a copy of every open file from its fork
    // until its exec closes it: a daemon that stopped a moment ago in a process that is just starting
    // a child (a session, git) can still seem to hold the lock for a few milliseconds.
    let deadline = std::time::Instant::now() + LOCK_PATIENCE;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(already_running(paths));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// How long [`take_lock`] tries a held lock again before it reports another daemon.
const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_millis(1000);

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// A running daemon.
pub struct DaemonHandle {
    daemon: Arc<Daemon>,
    bridge: Option<SocketAddr>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl DaemonHandle {
    /// The daemon (for the entry points the peer layer and tests call).
    pub fn daemon(&self) -> &Arc<Daemon> {
        &self.daemon
    }

    /// The address of the WebSocket bridge, when it runs.
    pub fn bridge_addr(&self) -> Option<SocketAddr> {
        self.bridge
    }

    /// Waits until the daemon is asked to stop (the `stop` op), then shuts it down.
    pub async fn wait(self) {
        let mut rx = self.daemon.shutdown.subscribe();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
        self.shutdown().await;
    }

    /// Ends every session, stops the servers and writes the state.
    pub async fn shutdown(self) {
        // `send_replace`: the value is set also when nobody subscribes (`session_wait` reads it).
        self.daemon.shutdown.send_replace(true);
        self.daemon.stop_rooms();
        self.daemon.close_all_sessions();
        for t in &self.tasks {
            t.abort();
        }
        // In a folder that another daemon made after this one's was deleted, the socket and the link
        // files are that daemon's: without them nothing on this computer would find it.
        if self.daemon.state_folder() == StateFolder::Ours {
            let _ = std::fs::remove_file(self.daemon.paths.socket());
            let _ = clear_external(&self.daemon.paths);
        }
        self.daemon.flush_files().await;
        self.daemon.persist.flush().await;
        lock(&self.daemon.lock_file).take();
    }
}

impl Daemon {
    /// Starts the daemon: loads or creates the state directory, writes the owner token and the plugin
    /// directory, binds the socket (and the bridge), and starts the background tasks.
    pub async fn start(cfg: Config) -> std::io::Result<DaemonHandle> {
        let paths = StatePaths::new(&cfg.state_dir);
        let (loaded, lock_file) = {
            let paths = paths.clone();
            let cfg_name = cfg.machine_name.clone();
            tokio::task::spawn_blocking(move || {
                let f = take_lock(&paths)?;
                load_node(&paths, cfg_name).map(|l| (l, f))
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??
        };
        let lock_id = lock_file.metadata().ok().and_then(|m| os::file_id(&m));
        let persist = persist::Persister::start(paths.root.clone(), lock_id.map(|id| (paths.lock(), id)));
        for (path, bytes) in &loaded.rewrites {
            persist.write(path.clone(), bytes.clone());
        }
        let was_live = loaded.was_live.clone();
        let owner_token = util::random_hex(32)?;
        persist
            .write_now(paths.owner_token(), format!("{owner_token}\n").into_bytes())
            .await?;
        let (events, _) = broadcast::channel(1024);
        let (shutdown, _) = watch::channel(false);
        let machine_id = loaded.keypair.machine_id();
        let daemon = Arc::new(Daemon {
            cfg,
            paths: paths.clone(),
            machine_id,
            keypair: loaded.keypair,
            machine_name: loaded.machine_name,
            owner_token,
            state: Mutex::new(State {
                credentials: loaded.credentials,
                workspaces: loaded.workspaces,
                damaged: loaded.damaged,
            }),
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            registering: Mutex::new(std::collections::HashSet::new()),
            settings: Mutex::new(loaded.settings),
            config_lock: Mutex::new(()),
            events,
            persist,
            shutdown,
            closing: std::sync::atomic::AtomicBool::new(false),
            wake: Notify::new(),
            net: room::Net::default(),
            files: files::Files::default(),
            join_offers: join::JoinOffers::default(),
            default_relay: loaded.relay,
            lock_file: Mutex::new(Some(lock_file)),
            lock_id,
        });
        daemon
            .net
            .own
            .set_loaded(loaded.computers, loaded.computers_damaged);
        *lock(&daemon.net.ended) = plan::load_ended(&paths.ended());
        plugin::write_plugin(&daemon).await?;
        // No registered session outlives its daemon: the link files of an earlier one name nothing.
        clear_external(&paths)?;
        prune_left(&paths);
        daemon.after_load(was_live).await;

        let mut tasks = Vec::new();
        let listener = server::bind(&paths).await?;
        tasks.push(tokio::spawn(server::serve(daemon.clone(), listener)));
        let mut bridge_addr = None;
        if let Some(port) = daemon.cfg.ui_bridge {
            let (l, addr) = bridge::bind(port).await?;
            bridge_addr = Some(addr);
            tasks.push(tokio::spawn(bridge::serve(daemon.clone(), l)));
        }
        tasks.push(tokio::spawn(wake::run(daemon.clone())));
        tasks.push(tokio::spawn(maintain(daemon.clone())));
        tasks.push(tokio::spawn(watch_state_folder(daemon.clone())));
        daemon.start_rooms();
        let d = daemon.clone();
        tokio::spawn(async move { d.flush_ended().await });
        Ok(DaemonHandle {
            daemon,
            bridge: bridge_addr,
            tasks,
        })
    }

    /// Whose the state folder is now, told by its lock file (blocking, one `stat`).
    fn state_folder(&self) -> StateFolder {
        let Some(ours) = self.lock_id else {
            return StateFolder::Ours;
        };
        match std::fs::metadata(self.paths.lock()) {
            Ok(m) if os::file_id(&m) == Some(ours) => StateFolder::Ours,
            Ok(_) => StateFolder::Anothers,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => StateFolder::Gone,
            // It cannot be looked at now: that says nothing.
            Err(_) => StateFolder::Ours,
        }
    }

    /// This machine's id.
    pub fn machine_id(&self) -> MachineId {
        self.machine_id
    }

    /// This machine's name.
    pub fn machine_name(&self) -> &str {
        &self.machine_name
    }

    /// The machine's Noise static key pair (for the peer step).
    pub fn keypair(&self) -> &StaticKeypair {
        &self.keypair
    }

    /// The configuration.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The state paths.
    pub fn paths(&self) -> &StatePaths {
        &self.paths
    }

    /// The owner token (the interface and the people commands read it from `run/owner.token`).
    pub fn owner_token(&self) -> &str {
        &self.owner_token
    }

    /// The workspaces' ids.
    pub fn workspace_ids(&self) -> Vec<WorkspaceId> {
        lock(&self.state).workspaces.keys().copied().collect()
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The machine's settings now.
    pub(crate) fn settings(&self) -> Settings {
        *lock(&self.settings)
    }

    /// The grant a member has on this machine in a workspace: their own, else the machine's default
    /// (section 3 rule 2). Not for this machine's own account (see [`smurg_proto::types::Grant::OWN_MACHINE`]).
    pub(crate) fn grant_of(&self, w: &Ws, u: &UserId) -> smurg_proto::types::Grant {
        w.grants
            .get(u)
            .copied()
            .unwrap_or_else(|| self.settings().grant_default)
    }

    /// Changes `config.json` (read, change, write atomically, under a lock) and then the settings in
    /// effect.
    pub(crate) fn write_config(&self, f: impl FnOnce(&mut NodeConfig)) -> ApiResult<Settings> {
        let _g = lock(&self.config_lock);
        let mut cfg = state::load_node_config(&self.paths.config())
            .map_err(|e| ApiError::internal(format!("config.json: {e}")))?;
        f(&mut cfg);
        util::write_atomic(&self.paths.config(), &json_bytes(&cfg))
            .map_err(|e| ApiError::internal(format!("config.json: {e}")))?;
        let s = settings_of(&cfg);
        *lock(&self.settings) = s;
        Ok(s)
    }

    pub(crate) fn session(&self, id: &SessionId) -> Option<Arc<Session>> {
        lock(&self.sessions).get(id).cloned()
    }

    pub(crate) fn all_sessions(&self) -> Vec<Arc<Session>> {
        lock(&self.sessions).values().cloned().collect()
    }

    pub(crate) fn publish(&self, ev: Event) {
        let _ = self.events.send(ev);
    }

    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub(crate) fn shutdown_rx(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// Asks the daemon to stop ([`DaemonHandle::wait`] then shuts it down).
    pub fn stop(&self) {
        self.request_stop();
    }

    pub(crate) fn request_stop(&self) {
        self.shutdown.send_replace(true);
    }

    pub(crate) fn poke_wake(&self) {
        self.wake.notify_one();
    }

    /// The account: the relay login, or the local account `local` with the OS user name.
    pub(crate) fn account(&self) -> Account {
        if let Some(c) = &self.state().credentials {
            return c.account.clone();
        }
        local_account()
    }

    // --- persistence of one workspace's files -----------------------------------------------------

    pub(crate) fn save(&self, ws: &Ws, what: Save) {
        let f = WsFiles::new(&self.paths, &ws.meta.id);
        let (name, bytes) = match what {
            Save::Grants => ("grants.json", json_bytes(&ws.grants)),
            Save::Inbox => ("inbox.json", json_compact(&ws.inbox)),
            Save::Meta => ("workspace.json", json_bytes(&ws.meta)),
            Save::Sessions => ("sessions.json", json_bytes(&ws.sessions)),
            Save::Invites => ("invites.json", json_bytes(&ws.invites)),
            Save::Roster => match ws.signed.to_bytes() {
                Ok(b) => ("roster.bin", b),
                Err(e) => {
                    eprintln!("smurg daemon: cannot encode the roster: {e}");
                    return;
                }
            },
        };
        self.persist.write(f.file(name), bytes);
    }

    /// Writes one mail's file (or removes it when the mail is gone).
    pub(crate) fn save_mail(&self, ws: &Ws, k: &MailKey) {
        let f = WsFiles::new(&self.paths, &ws.meta.id);
        match ws.mail_get(k) {
            Some(r) => self.persist.write(f.mail(k), json_compact(r)),
            None => self.persist.remove(f.mail(k)),
        }
    }

    /// Writes one task's file (or removes it when the task is gone).
    pub(crate) fn save_task(&self, ws: &Ws, id: &TaskId) {
        let f = WsFiles::new(&self.paths, &ws.meta.id);
        match ws.task_get(id) {
            Some(t) => self.persist.write(f.task(id), json_compact(t)),
            None => self.persist.remove(f.task(id)),
        }
    }

    /// Prunes one workspace (section 11) and removes the files of what was pruned. Ended sessions leave
    /// the list a day after they ended.
    pub(crate) fn prune_ws(&self, ws: &mut Ws) {
        let now = util::now_ms();
        let (mail, tasks) = ws.prune(now);
        for k in &mail {
            self.save_mail(ws, k);
        }
        for t in &tasks {
            self.save_task(ws, t);
        }
        let ended = ws.prune_ended(now);
        if !ended.is_empty() {
            self.forget_sessions(&ended);
            self.save(ws, Save::Sessions);
            self.publish_sessions(ws);
        }
    }

    /// Drops the in-memory side of sessions whose records left the list (an ended terminal keeps its
    /// screen and output tail in memory until then).
    pub(crate) fn forget_sessions(&self, ids: &[SessionId]) {
        let mut map = lock(&self.sessions);
        for id in ids {
            if map.get(id).is_some_and(|s| s.pty.has_exited()) {
                map.remove(id);
            }
        }
    }

    /// After the load: the sessions that were live when the daemon stopped exited (their tasks are
    /// `lost`, their unread mail goes to the inbox), offers left without an answer fail, and every
    /// workspace is pruned.
    async fn after_load(self: &Arc<Self>, was_live: Vec<(WorkspaceId, SessionId)>) {
        for (ws, sid) in was_live {
            self.session_gone(ws, sid).await;
        }
        for ws in self.workspace_ids() {
            self.fail_stale_offers(ws);
            self.outbox_sweep(&ws);
            let mut st = self.state();
            if let Some(w) = st.workspaces.get_mut(&ws) {
                self.prune_ws(w);
            }
        }
    }

    /// The error for an op on a damaged workspace, if it is one.
    pub(crate) fn damaged_error(&self, ws: &WorkspaceId) -> Option<ApiError> {
        self.state().damaged.get(ws).map(|d| {
            ApiError::new(
                smurg_proto::ErrorCode::NoWorkspace,
                format!(
                    "the workspace {ws} is damaged ({}): repair the file or remove {}",
                    d.message,
                    self.paths.workspace(ws).display()
                ),
            )
        })
    }

    /// Records a problem of a workspace for `status` and as an inbox item for the owner.
    pub(crate) fn note_problem(&self, ws: &WorkspaceId, message: String) {
        let mut st = self.state();
        let Some(w) = st.workspaces.get_mut(ws) else {
            return;
        };
        if w.problems.contains(&message) {
            return;
        }
        eprintln!("smurg daemon: {ws}: {message}");
        w.problems.push(message.clone());
        if w.problems.len() > 20 {
            w.problems.remove(0);
        }
        w.push_item(state::StoredKind::Problem { message });
        self.save(w, Save::Inbox);
        self.publish_inbox(w);
    }

    /// The relay refused to register (claim) a workspace this machine owns: shown in `status` and as
    /// an inbox item, never silent.
    pub(crate) fn claim_failed(&self, ws: &WorkspaceId, e: &ApiError) {
        self.note_problem(
            ws,
            format!("the relay did not register this workspace ({e}); others cannot join or reach it until it does"),
        );
    }

    /// Removes a problem that is solved.
    pub(crate) fn clear_problem(&self, ws: &WorkspaceId, prefix: &str) {
        if let Some(w) = self.state().workspaces.get_mut(ws) {
            w.problems.retain(|p| !p.starts_with(prefix));
        }
    }

    // --- events ------------------------------------------------------------------------------------

    pub(crate) fn publish_sessions(&self, ws: &Ws) {
        let sessions: Vec<SessionInfo> = ws.sessions.iter().map(|s| s.info.clone()).collect();
        // Every member has at least the viewer role, which lists sessions: all peers get the list. A
        // full queue is remembered: the latest list goes out when there is room again.
        let ev = smurg_proto::peer::PeerMsg::Ev(smurg_proto::peer::PeerEvent::Sessions(sessions.clone()));
        for h in self.peer_handles(&ws.meta.id) {
            if h.out.try_send(ev.clone()).is_err() {
                h.mark_dirty(peers::Dirty::Sessions);
            }
        }
        self.publish(Event::Sessions(SessionsEvent {
            workspace: ws.meta.id,
            machine: self.machine_id,
            sessions,
        }));
    }

    pub(crate) fn publish_inbox(&self, ws: &Ws) {
        self.publish(Event::Inbox(InboxEvent {
            workspace: ws.meta.id,
            items: ws.inbox_previews(),
        }));
    }

    pub(crate) fn publish_task(&self, ws: WorkspaceId, task: &Task) {
        self.publish(Event::Tasks(TasksEvent {
            workspace: ws,
            task: task.clone(),
        }));
    }

    /// The sessions of this machine in a workspace (the peer `ListSessions` answer).
    pub fn local_sessions(&self, ws: &WorkspaceId) -> Vec<SessionInfo> {
        self.state()
            .workspaces
            .get(ws)
            .map(|w| w.sessions.iter().map(|s| s.info.clone()).collect())
            .unwrap_or_default()
    }

    /// Adds a member (and optionally a machine) to a workspace this machine owns and signs roster
    /// version+1. The owner's side of a join (section 4) calls this; tests use it to have members of
    /// another account.
    pub fn admit_member(&self, ws: &WorkspaceId, member: Member, machine: Option<Machine>) -> ApiResult<u64> {
        let mut st = self.state();
        let w = st
            .workspaces
            .get_mut(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let key = w
            .key
            .clone()
            .ok_or_else(|| ApiError::forbidden("only the owner's machine signs the roster"))?;
        let mut r: Roster = w.roster.clone();
        if r.member(&member.user_id).is_none() {
            let mut member = member;
            member.name = join::unique_member_name(&r, &member.name);
            r.members.push(member);
        }
        if let Some(m) = machine
            && r.machine(&m.machine_id).is_none()
        {
            r.machines.push(m);
        }
        r.version += 1;
        r.issued_at = util::now_ms();
        let signed = SignedRoster::sign(&r, &key)?;
        w.roster = r;
        w.signed = signed;
        self.save(w, Save::Roster);
        let v = w.roster.version;
        drop(st);
        self.publish_roster(ws);
        self.roster_changed(ws, &[]);
        Ok(v)
    }

    /// The signed roster this machine holds for a workspace.
    pub fn signed_roster(&self, ws: &WorkspaceId) -> Option<SignedRoster> {
        self.state().workspaces.get(ws).map(|w| w.signed.clone())
    }

    /// True when a channel to machine `m` finished its hello.
    pub fn has_channel(&self, ws: &WorkspaceId, m: &MachineId) -> bool {
        self.peer_handle(ws, m).is_some()
    }

    /// Sets when an invite expires (tests; the interface may use it to shorten an invite).
    pub fn set_invite_expiry(
        &self,
        ws: &WorkspaceId,
        id: &smurg_proto::ids::InviteId,
        expires_at: u64,
    ) -> ApiResult<()> {
        let mut st = self.state();
        let w = st
            .workspaces
            .get_mut(ws)
            .ok_or_else(|| ApiError::not_found("no such workspace"))?;
        let i = w
            .invites
            .iter_mut()
            .find(|i| &i.invite_id == id)
            .ok_or_else(|| ApiError::not_found("no such invite"))?;
        i.expires_at = expires_at;
        self.save(w, Save::Invites);
        Ok(())
    }

    /// Ends every session of this daemon (signals only the process groups it spawned), as the daemon
    /// does when it stops.
    pub fn close_sessions(&self) {
        self.close_all_sessions();
    }

    fn close_all_sessions(&self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        for s in self.all_sessions() {
            s.pty.close();
        }
    }
}

/// Empties `run/external/` (mode 0700): the link files of registered sessions.
fn clear_external(paths: &StatePaths) -> std::io::Result<()> {
    let dir = paths.external();
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    util::private_dir(&dir)
}

/// Removes the marks of Claude Code processes that left and have ended since (`run/left/<pid>`). A
/// mark outlives a daemon restart and the trimming of old session records; it goes with its process.
fn prune_left(paths: &StatePaths) {
    let Ok(rd) = std::fs::read_dir(paths.left()) else {
        return;
    };
    for e in rd.flatten() {
        let alive = e
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(os::exists);
        if !alive {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Which file of a workspace to write.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Save {
    Grants,
    Inbox,
    Sessions,
    Roster,
    Invites,
    Meta,
}

/// How often the daemon prunes and sweeps.
const MAINTAIN_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// Prunes every workspace and sweeps the outboxes, every hour.
/// Whose the state folder is ([`Daemon::state_folder`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateFolder {
    /// The lock file is the one this daemon holds.
    Ours,
    /// It is not there: the folder was deleted under this daemon.
    Gone,
    /// It is another file: the folder was deleted, and another daemon made it again.
    Anothers,
}

/// How often [`watch_state_folder`] looks, and how many times in a row the folder must be gone before the
/// daemon stops (a minute: a home folder on a network can be away for a moment).
const FOLDER_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
const FOLDER_GONE: u32 = 12;

/// Stops a daemon whose state folder was deleted while it ran (`rm -rf ~/.smurg`). Its lock went with the
/// folder, so the next `smurg setup` starts a second daemon there, with a new key: this one would go on
/// unseen, as a second computer with the same name in the account, on the version it was started with, and
/// no command here reaches it any more.
async fn watch_state_folder(d: Arc<Daemon>) {
    let mut stop = d.shutdown_rx();
    let mut gone = 0;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(FOLDER_EVERY) => {}
            _ = stop.changed() => return,
        }
        let of = d.clone();
        let folder = tokio::task::spawn_blocking(move || of.state_folder())
            .await
            .unwrap_or(StateFolder::Ours);
        gone = if folder == StateFolder::Gone { gone + 1 } else { 0 };
        if folder == StateFolder::Anothers || gone >= FOLDER_GONE {
            eprintln!(
                "smurg daemon: the state folder {} was deleted while this daemon ran: it stops",
                d.paths.root.display()
            );
            d.request_stop();
            return;
        }
    }
}

async fn maintain(d: Arc<Daemon>) {
    let mut stop = d.shutdown_rx();
    loop {
        tokio::select! {
            _ = tokio::time::sleep(MAINTAIN_EVERY) => {}
            _ = stop.changed() => return,
        }
        d.flush_ended().await;
        for ws in d.workspace_ids() {
            d.outbox_sweep(&ws);
            let mut st = d.state();
            if let Some(w) = st.workspaces.get_mut(&ws) {
                d.prune_ws(w);
            }
        }
    }
}

pub(crate) fn local_account() -> Account {
    Account {
        user_id: local_user(),
        name: util::os_user_name(),
        email: String::new(),
        relay: String::new(),
    }
}

/// The account id of the local account (used until the relay login step exists).
#[allow(clippy::expect_used)] // a fixed literal that passes the id rules, not outside input
pub(crate) fn local_user() -> UserId {
    UserId::new("local").expect("\"local\" is a valid user id")
}

/// The settings a `config.json` says.
fn settings_of(cfg: &NodeConfig) -> Settings {
    Settings {
        grant_default: cfg
            .grant_default
            .unwrap_or(smurg_proto::types::Grant::MEMBER_DEFAULT),
        auto_register: cfg.auto_register.unwrap_or(true),
        approve_messages: cfg.approve_messages.unwrap_or(true),
        share_conversations: cfg.share_conversations.unwrap_or(true),
        own_computers: cfg.own_computers.unwrap_or_default(),
        default_agent: cfg.default_agent,
    }
}

/// A damaged `grants.json` fails closed for good: the set-aside file reads as missing after a
/// restart, so the closed default is written to `config.json` until the owner opens it again. The
/// workspace load calls this just before it sets a damaged `grants.json` aside (only for a workspace
/// whose essential files loaded), so a daemon that dies in between has closed the default already.
fn close_default(paths: &StatePaths, cfg: &mut NodeConfig) -> std::io::Result<()> {
    if cfg.grant_default != Some(smurg_proto::types::Grant::CLOSED) {
        cfg.grant_default = Some(smurg_proto::types::Grant::CLOSED);
        util::write_atomic(&paths.config(), &json_bytes(cfg))?;
        eprintln!(
            "smurg daemon: a grants.json was damaged: the machine's default grant is now viewer, mail: ask"
        );
    }
    Ok(())
}

struct Loaded {
    relay: Option<String>,
    settings: Settings,
    keypair: StaticKeypair,
    machine_name: String,
    credentials: Option<Credentials>,
    /// `computers.json`, and whether it was damaged and set aside.
    computers: state::Computers,
    computers_damaged: bool,
    workspaces: BTreeMap<WorkspaceId, Ws>,
    damaged: BTreeMap<WorkspaceId, Damaged>,
    rewrites: Vec<(PathBuf, Vec<u8>)>,
    was_live: Vec<(WorkspaceId, SessionId)>,
}

/// Loads (or creates) the node files and every workspace (blocking).
fn load_node(paths: &StatePaths, name_override: Option<String>) -> std::io::Result<Loaded> {
    state::remove_temp_files(&paths.root);
    state::remove_temp_files(&paths.run());
    let keypair = match std::fs::read_to_string(paths.node_key()) {
        Ok(s) => {
            let b: [u8; 32] = hex::decode(s.trim())
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| std::io::Error::other("node.key is malformed"))?;
            StaticKeypair::from_private(b).map_err(|e| std::io::Error::other(e.to_string()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let k = StaticKeypair::generate().map_err(|e| std::io::Error::other(e.to_string()))?;
            util::write_atomic(
                &paths.node_key(),
                format!("{}\n", hex::encode(k.private)).as_bytes(),
            )?;
            k
        }
        Err(e) => return Err(e),
    };
    let mut cfg: NodeConfig = state::load_node_config(&paths.config())?;
    let machine_name = match name_override.or(cfg.machine_name.clone()) {
        Some(n) if smurg_proto::types::validate_name(&n).is_ok() => n,
        Some(n) => {
            return Err(std::io::Error::other(format!(
                "the machine name {n:?} is not valid (1 to 64 of A-Z a-z 0-9 . _ -)"
            )));
        }
        None => util::default_machine_name(),
    };
    if cfg.machine_name.is_none() {
        cfg.machine_name = Some(machine_name.clone());
        util::write_atomic(&paths.config(), &json_bytes(&cfg))?;
    }
    let credentials = state::load_credentials(&paths.credentials())?;
    // The other computers of the account (never this one: the list can be one that a daemon with another
    // key left here). A list that cannot be read fails closed: who was blocked is
    // no longer known, so no computer is let in by itself any more. That is written to `config.json`
    // before the file is set aside: a daemon that dies in between has closed already.
    let (computers, computers_damaged) = match state::load_computers(&paths.computers()) {
        Ok(mut c) => {
            c.computers.retain(|c| c.machine_id != keypair.machine_id());
            (c, false)
        }
        Err(e) => {
            if cfg.own_computers.unwrap_or_default() == smurg_proto::local::OwnPolicy::Allow {
                cfg.own_computers = Some(smurg_proto::local::OwnPolicy::Ask);
                util::write_atomic(&paths.config(), &json_bytes(&cfg))?;
            }
            let new = state::set_aside(&paths.computers());
            eprintln!(
                "smurg daemon: {e}; set aside as {new}: the computers of your account now wait for your word before they may use this one"
            );
            (state::Computers::default(), true)
        }
    };
    let mut workspaces = BTreeMap::new();
    let mut damaged = BTreeMap::new();
    let mut rewrites = Vec::new();
    let mut was_live = Vec::new();
    if let Ok(rd) = std::fs::read_dir(paths.workspaces()) {
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let mut close_failed = None;
            let loaded = state::load_workspace(&dir, &mut || {
                close_default(paths, &mut cfg).inspect_err(|e| {
                    close_failed = Some(std::io::Error::new(e.kind(), e.to_string()));
                })
            });
            if let Some(e) = close_failed {
                return Err(e);
            }
            match loaded {
                Ok(LoadedWs::Ok(ws, live)) => {
                    if !live.is_empty() {
                        rewrites.push((dir.join("sessions.json"), json_bytes(&ws.sessions)));
                    }
                    was_live.extend(live.into_iter().map(|s| (ws.meta.id, s)));
                    workspaces.insert(ws.meta.id, *ws);
                }
                Ok(LoadedWs::Damaged(d)) => {
                    eprintln!("smurg daemon: the workspace {} is damaged: {}", d.id, d.message);
                    damaged.insert(d.id, d);
                }
                Err(e) => eprintln!("smurg daemon: skipping {}: {e}", dir.display()),
            }
        }
    }
    Ok(Loaded {
        settings: settings_of(&cfg),
        relay: cfg.relay.clone(),
        keypair,
        machine_name,
        credentials,
        computers,
        computers_damaged,
        workspaces,
        damaged,
        rewrites,
        was_live,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// `computers.json` can be one that a daemon with another key left in the folder: this computer is
    /// not one of its own other computers.
    #[test]
    fn a_list_of_computers_never_names_this_one() {
        let t = tempfile::tempdir().unwrap();
        let paths = StatePaths::new(t.path());
        let me = load_node(&paths, None).unwrap().keypair.machine_id();
        let other = MachineId::from_noise_key(&[9; 32]);
        let known = |m: MachineId| state::KnownComputer {
            machine_id: m,
            key: hex::encode([9; 32]),
            name: "a-box".into(),
            decision: state::Decision::Allowed,
            first_seen: 1,
            last_seen: 1,
        };
        let list = state::Computers {
            computers: vec![known(me), known(other)],
            ..Default::default()
        };
        util::write_atomic(&paths.computers(), &json_bytes(&list)).unwrap();
        let l = load_node(&paths, None).unwrap();
        let ids: Vec<_> = l.computers.computers.iter().map(|c| c.machine_id).collect();
        assert_eq!(ids, [other]);
        assert!(!l.computers_damaged);
    }

    /// A damaged `grants.json` closes the machine's default in `config.json` before the load sets
    /// the file aside, and only when the workspace's essential files loaded: a workspace that is damaged
    /// anyway keeps its `grants.json`, which must not close the default again at every start.
    #[test]
    fn damaged_grants_close_the_default_only_when_set_aside() {
        let closed = Some(smurg_proto::types::Grant::CLOSED);
        let t = tempfile::tempdir().unwrap();
        let paths = StatePaths::new(t.path());
        let dir = paths
            .workspaces()
            .join(WorkspaceId::from_random_bytes([1; 16]).to_string());
        std::fs::create_dir_all(&dir).unwrap();
        state::tests::fixture(&dir);
        std::fs::write(dir.join("grants.json"), b"{nope").unwrap();
        let l = load_node(&paths, None).unwrap();
        assert_eq!(l.workspaces.len(), 1);
        assert!(l.workspaces.values().all(|w| w.grants_damaged));
        assert_eq!(l.settings.grant_default, smurg_proto::types::Grant::CLOSED);
        let stored = state::load_node_config(&paths.config()).unwrap();
        assert_eq!(stored.grant_default, closed);
        assert!(!dir.join("grants.json").exists(), "set aside");

        // The owner opens it again; the next start leaves it open.
        let mut cfg = state::load_node_config(&paths.config()).unwrap();
        cfg.grant_default = Some(smurg_proto::types::Grant::MEMBER_DEFAULT);
        util::write_atomic(&paths.config(), &json_bytes(&cfg)).unwrap();
        load_node(&paths, None).unwrap();
        let stored = state::load_node_config(&paths.config()).unwrap();
        assert_eq!(
            stored.grant_default,
            Some(smurg_proto::types::Grant::MEMBER_DEFAULT)
        );

        // A workspace whose roster is damaged keeps its damaged grants.json; that closes nothing, at
        // the first start and at every later one.
        std::fs::write(dir.join("roster.bin"), b"junk").unwrap();
        std::fs::write(dir.join("grants.json"), b"{nope").unwrap();
        for _ in 0..2 {
            let l = load_node(&paths, None).unwrap();
            assert_eq!(l.damaged.len(), 1);
            assert_eq!(
                l.settings.grant_default,
                smurg_proto::types::Grant::MEMBER_DEFAULT
            );
            let stored = state::load_node_config(&paths.config()).unwrap();
            assert_eq!(
                stored.grant_default,
                Some(smurg_proto::types::Grant::MEMBER_DEFAULT)
            );
            assert!(dir.join("grants.json").exists());
        }
    }
}
