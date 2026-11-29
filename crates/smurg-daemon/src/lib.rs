//! `smurg-daemon`: the node daemon of smurg 0.8.0 (docs/design/v0.8.0/DESIGN.md).
//!
//! It owns everything on this machine: the state directory, the local API on the Unix socket (and the
//! WebSocket bridge for the desktop UI in development), the terminals (`claude` and shell sessions),
//! their hooks and status, mail and tasks between agents, grants, the inbox and git worktrees.
//!
//! Between machines (sections 4 to 6): the relay login and the room socket of each workspace
//! (`room`), one Noise channel per pair of machines (`peers`), the serving of a peer's requests with the
//! grant check first (`serve`), invites, joins and removals (`join`). Mail for another machine waits in
//! the outbox ([`state::MailRec::outbox`]) until that machine acknowledges it.

#![forbid(unsafe_code)]

pub mod config;
pub mod error;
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
mod peers;
mod plugin;
mod room;
mod serve;
mod server;
mod sessions;
mod tasks;
pub mod termq;
mod wake;
mod worktree;

pub use config::{Config, StatePaths, Timings};
pub use error::{ApiError, ApiResult};

use crate::state::{Credentials, NodeConfig, Ws, WsFiles, json_bytes};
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
    events: broadcast::Sender<Event>,
    persist: persist::Persister,
    shutdown: watch::Sender<bool>,
    wake: Notify,
    net: room::Net,
    files: files::Files,
    default_relay: Option<String>,
}

/// The daemon's in-memory state.
pub(crate) struct State {
    pub credentials: Option<Credentials>,
    pub workspaces: BTreeMap<WorkspaceId, Ws>,
}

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
        let _ = self.daemon.shutdown.send(true);
        self.daemon.stop_rooms();
        self.daemon.close_all_sessions();
        for t in &self.tasks {
            t.abort();
        }
        let _ = std::fs::remove_file(self.daemon.paths.socket());
        self.daemon.flush_files().await;
        self.daemon.persist.flush().await;
    }
}

impl Daemon {
    /// Starts the daemon: loads or creates the state directory, writes the owner token and the plugin
    /// directory, binds the socket (and the bridge), and starts the background tasks.
    pub async fn start(cfg: Config) -> std::io::Result<DaemonHandle> {
        let paths = StatePaths::new(&cfg.state_dir);
        let loaded = {
            let paths = paths.clone();
            let cfg_name = cfg.machine_name.clone();
            tokio::task::spawn_blocking(move || load_node(&paths, cfg_name))
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))??
        };
        let persist = persist::Persister::start(paths.root.clone());
        for (path, bytes) in &loaded.rewrites {
            persist.write(path.clone(), bytes.clone());
        }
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
            }),
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            events,
            persist,
            shutdown,
            wake: Notify::new(),
            net: room::Net::default(),
            files: files::Files::default(),
            default_relay: loaded.relay,
        });
        plugin::write_plugin(&daemon).await?;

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
        daemon.start_rooms();
        Ok(DaemonHandle {
            daemon,
            bridge: bridge_addr,
            tasks,
        })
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

    /// The owner token (the app and the people commands read it from `run/owner.token`).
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
        let _ = self.shutdown.send(true);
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
            Save::Mail => ("mail.json", json_bytes(&ws.mail)),
            Save::Tasks => ("tasks.json", json_bytes(&ws.tasks)),
            Save::Inbox => ("inbox.json", json_bytes(&ws.inbox)),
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

    // --- events ------------------------------------------------------------------------------------

    pub(crate) fn publish_sessions(&self, ws: &Ws) {
        let sessions: Vec<SessionInfo> = ws.sessions.iter().map(|s| s.info.clone()).collect();
        // Every member has at least the viewer role, which lists sessions: all peers get the list.
        self.broadcast_peers(
            &ws.meta.id,
            &smurg_proto::peer::PeerMsg::Ev(smurg_proto::peer::PeerEvent::Sessions(sessions.clone())),
            &[],
        );
        self.publish(Event::Sessions(SessionsEvent {
            workspace: ws.meta.id,
            machine: self.machine_id,
            sessions,
        }));
    }

    pub(crate) fn publish_inbox(&self, ws: &Ws) {
        self.publish(Event::Inbox(InboxEvent {
            workspace: ws.meta.id,
            items: ws.inbox.clone(),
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

    /// Sets when an invite expires (tests; the app may use it to shorten an invite).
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

    /// Ends every session of this daemon (signals only the process groups it spawned).
    pub fn close_sessions(&self) {
        self.close_all_sessions();
    }

    fn close_all_sessions(&self) {
        for s in self.all_sessions() {
            s.pty.close();
        }
    }
}

/// Which file of a workspace to write.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Save {
    Grants,
    Mail,
    Tasks,
    Inbox,
    Sessions,
    Roster,
    Invites,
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

struct Loaded {
    relay: Option<String>,
    keypair: StaticKeypair,
    machine_name: String,
    credentials: Option<Credentials>,
    workspaces: BTreeMap<WorkspaceId, Ws>,
    rewrites: Vec<(PathBuf, Vec<u8>)>,
}

/// Loads (or creates) the node files and every workspace (blocking).
fn load_node(paths: &StatePaths, name_override: Option<String>) -> std::io::Result<Loaded> {
    util::private_dir(&paths.root)?;
    util::private_dir(&paths.run())?;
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
    let mut workspaces = BTreeMap::new();
    let mut rewrites = Vec::new();
    if let Ok(rd) = std::fs::read_dir(paths.workspaces()) {
        for entry in rd.flatten() {
            let dir = entry.path();
            match state::load_workspace(&dir) {
                Ok((ws, changed)) => {
                    if changed {
                        rewrites.push((dir.join("sessions.json"), json_bytes(&ws.sessions)));
                    }
                    workspaces.insert(ws.meta.id, ws);
                }
                Err(e) => eprintln!("smurg daemon: skipping {}: {e}", dir.display()),
            }
        }
    }
    Ok(Loaded {
        relay: cfg.relay.clone(),
        keypair,
        machine_name,
        credentials,
        workspaces,
        rewrites,
    })
}
