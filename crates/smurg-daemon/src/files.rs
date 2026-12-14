//! The file tree and the shared editor (section 10), wired to the local API and the peer channels.
//!
//! One engine per workspace ([`Engine`]: the `smurg-files` tree, its documents and a watcher), made on
//! the first `files.*` / `doc.*` call or peer request and kept in step with the worktree list. The
//! caller's role comes from the caller: the owner's app is `agent` with every file; a peer gets the
//! role of its member's grant at request time, with the secret rule (`Access::peer`).
//!
//! Document messages go to the clients that opened the document, never to every subscriber:
//!
//! - a local app connection ([`Client::App`]) gets `doc` events on its own connection;
//! - a peer ([`Client::Peer`]) gets `PeerEvent::Doc*`. Its daemon fans them out to its own app
//!   connections that opened that document ([`RemoteDoc`]), and passes their changes on to the other
//!   connections there, since the machine that has the file sees that machine as one client.
//!
//! Nothing here waits on a client: every delivery is a `try_send`. A connection or a peer whose queue
//! is full is dropped from its documents and told `closed` (from a task of its own); it opens again.

use crate::error::{ApiError, ApiResult};
use crate::mail::Caller;
use crate::peers::{AWARENESS_BURST, PeerHandle};
use crate::{Daemon, lock, worktree};
use smurg_files::{
    Access, Delivery, DocMsg, Docs, DocsConfig, FileTree, FileWatcher, FilesChanged, FilesError,
    IgnoreOptions, Roots, WatchOptions, awareness_entries, awareness_removal, is_secret_path,
    sync_message_update,
};
use smurg_proto::Base64Bytes;
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::local::{
    DocAwarenessParams, DocCloseParams, DocEvent, DocEventKind, DocOpenParams, DocOpenResult, DocSyncParams,
    DocSyncResult, DocUpdateParams, Empty, Event, FilesEvent, FilesListResult, FilesReadResult,
    FilesWriteResult, Op, RequestId,
};
use smurg_proto::peer::{PeerError, PeerEvent, PeerMsg, PeerReq, PeerRes};
use smurg_proto::types::{Capability, FileRef, Role, validate_name};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The documents one peer machine may have open here at once.
pub(crate) const MAX_PEER_DOCS: usize = 16;
/// How long a request about a document on another machine may take.
const DOC_FORWARD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the answer to `doc.close` waits for the other machine to learn of it; the telling itself
/// goes on after that.
const DOC_CLOSE_WAIT: Duration = Duration::from_secs(3);
/// How long a message to a client that was too slow (its `closed`, a late answer) may wait for room
/// in its queue. It waits in a task of its own, never in the engine or a channel actor.
const CLOSED_NOTICE_TIMEOUT: Duration = Duration::from_secs(60);
/// The most paths a peer's `FilesChanged` may carry.
const MAX_REMOTE_PATHS: usize = 1024;

/// A local API connection's id (unique for the daemon's life).
pub(crate) type ConnId = u64;

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

/// A new connection id.
pub(crate) fn new_conn_id() -> ConnId {
    NEXT_CONN.fetch_add(1, Ordering::Relaxed)
}

/// Who has a document open on this machine.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Client {
    /// A local app connection (owner auth).
    App(ConnId),
    /// Another machine (one client however many windows it has open).
    Peer(MachineId),
}

/// One workspace's files and documents on this machine.
pub(crate) struct Engine {
    pub ws: WorkspaceId,
    pub tree: Arc<FileTree>,
    pub docs: Docs<Client>,
    watcher: Mutex<Option<FileWatcher>>,
    files_tx: mpsc::Sender<FilesChanged>,
    drains: Vec<JoinHandle<()>>,
    /// When a request named a worktree the roots did not have, and they were read again.
    looked_again: Mutex<Option<std::time::Instant>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        for t in &self.drains {
            t.abort();
        }
    }
}

/// A document of another machine that local connections have open.
#[derive(Default)]
struct RemoteDoc {
    conns: BTreeMap<ConnId, RemoteConn>,
}

#[derive(Default)]
struct RemoteConn {
    /// The awareness ids this connection announced, with their last clock.
    aw: BTreeMap<u64, u32>,
    /// Its last awareness update with a state, for connections that open the document later.
    last_aw: Option<Vec<u8>>,
}

type RemoteKey = (WorkspaceId, MachineId, FileRef);

/// The daemon's part for files and documents.
#[derive(Default)]
pub(crate) struct Files {
    engines: Mutex<HashMap<WorkspaceId, Arc<Engine>>>,
    creating: tokio::sync::Mutex<()>,
    /// The connections that opened a document (local or remote), for the `doc` events.
    conns: Mutex<HashMap<ConnId, mpsc::Sender<String>>>,
    remote: Mutex<HashMap<RemoteKey, RemoteDoc>>,
}

fn fe(e: FilesError) -> ApiError {
    ApiError::new(e.code, e.message)
}

fn pe(e: FilesError) -> PeerError {
    PeerError::new(e.code, e.message)
}

fn unexpected() -> ApiError {
    ApiError::internal("the other machine answered with something unexpected")
}

fn ok<T: serde::Serialize>(v: &T) -> ApiResult<serde_json::Value> {
    serde_json::to_value(v).map_err(|e| ApiError::internal(e.to_string()))
}

/// The document requests a peer's channel actor serves itself, in order (they are quick and only
/// touch memory); the rest are served in tasks.
pub(crate) fn served_in_order(body: &PeerReq) -> bool {
    matches!(
        body,
        PeerReq::DocSync { .. }
            | PeerReq::DocUpdate { .. }
            | PeerReq::DocAwareness { .. }
            | PeerReq::DocClose { .. }
    )
}

/// The `doc` event kind and bytes of a message.
fn doc_kind(msg: DocMsg) -> (DocEventKind, Vec<u8>) {
    match msg {
        DocMsg::Update(u) => (DocEventKind::Update, u),
        DocMsg::Awareness(a) => (DocEventKind::Awareness, a),
        DocMsg::Conflict(t) => (DocEventKind::Conflict, t.into_bytes()),
        DocMsg::SaveFailed(t) => (DocEventKind::SaveFailed, t.into_bytes()),
        DocMsg::Saved => (DocEventKind::Saved, Vec::new()),
        DocMsg::Reloaded => (DocEventKind::Reloaded, Vec::new()),
        DocMsg::Closed => (DocEventKind::Closed, Vec::new()),
    }
}

/// The peer event of a message.
fn peer_event(file: FileRef, msg: DocMsg) -> PeerEvent {
    match msg {
        DocMsg::Update(update) => PeerEvent::DocUpdate { file, update },
        DocMsg::Awareness(update) => PeerEvent::DocAwareness { file, update },
        DocMsg::Conflict(message) => PeerEvent::DocConflict { file, message },
        DocMsg::SaveFailed(message) => PeerEvent::DocSaveFailed { file, message },
        DocMsg::Saved => PeerEvent::DocSaved { file },
        DocMsg::Reloaded => PeerEvent::DocReloaded { file },
        DocMsg::Closed => PeerEvent::DocClosed { file },
    }
}

fn doc_line(
    ws: WorkspaceId,
    machine: MachineId,
    file: FileRef,
    kind: DocEventKind,
    data: Vec<u8>,
) -> Option<String> {
    Event::Doc(DocEvent {
        workspace: ws,
        machine,
        file,
        kind,
        data: Base64Bytes::new(data),
    })
    .to_line()
    .ok()
}

/// The roots of a workspace folder: the folder and its smurg worktrees.
async fn build_roots(folder: &Path) -> ApiResult<Roots> {
    let list = worktree::list(folder).await.unwrap_or_default();
    let folder = folder.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut roots = Roots::new(&folder).map_err(fe)?;
        for w in list.iter().filter(|w| !w.main) {
            if let Err(e) = roots.insert_worktree(&w.name, worktree::worktree_path(&folder, &w.name)) {
                eprintln!("smurg daemon: the worktree {} is not served: {e}", w.name);
            }
        }
        Ok(roots)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?
}

/// Starts a watcher (off the runtime: a recursive watch of a large tree takes a while). A watcher that
/// cannot start (for example the system's limit of watches) leaves the tree without `files` events.
async fn start_watcher(roots: Roots, tx: mpsc::Sender<FilesChanged>) -> Option<FileWatcher> {
    let r =
        tokio::task::spawn_blocking(move || FileWatcher::start(&roots, tx, WatchOptions::default())).await;
    match r {
        Ok(Ok(w)) => Some(w),
        Ok(Err(e)) => {
            eprintln!("smurg daemon: files are not watched: {e}");
            None
        }
        Err(_) => None,
    }
}

impl Daemon {
    // --- engines -------------------------------------------------------------------------------------

    /// The engine of a workspace when it runs.
    fn engine_now(&self, ws: &WorkspaceId) -> Option<Arc<Engine>> {
        lock(&self.files.engines).get(ws).cloned()
    }

    /// The engine of a workspace, started on first use.
    async fn engine(self: &Arc<Self>, ws: &WorkspaceId) -> ApiResult<Arc<Engine>> {
        if let Some(e) = self.engine_now(ws) {
            return Ok(e);
        }
        let _g = self.files.creating.lock().await;
        if let Some(e) = self.engine_now(ws) {
            return Ok(e);
        }
        let folder = self.folder_of(ws)?;
        let roots = build_roots(&folder).await?;
        let tree = Arc::new(FileTree::new(roots.clone(), IgnoreOptions::default()));
        let (docs, mut doc_rx) = Docs::new(tree.clone(), DocsConfig::default());
        let (files_tx, mut files_rx) = mpsc::channel(64);
        let watcher = start_watcher(roots, files_tx.clone()).await;
        let weak: Weak<Daemon> = Arc::downgrade(self);
        let w2 = weak.clone();
        let id = *ws;
        let doc_drain = tokio::spawn(async move {
            while let Some(del) = doc_rx.recv().await {
                let Some(d) = weak.upgrade() else { return };
                d.deliver(id, vec![del]);
            }
        });
        let files_drain = tokio::spawn(async move {
            while let Some(ch) = files_rx.recv().await {
                let Some(d) = w2.upgrade() else { return };
                d.local_files_changed(id, ch);
            }
        });
        let e = Arc::new(Engine {
            ws: *ws,
            tree,
            docs,
            watcher: Mutex::new(watcher),
            files_tx,
            drains: vec![doc_drain, files_drain],
            looked_again: Mutex::new(None),
        });
        lock(&self.files.engines).insert(*ws, e.clone());
        Ok(e)
    }

    /// The engine, with its roots made again first when `worktree` names one it does not know (a
    /// worktree made outside smurg).
    async fn engine_for(
        self: &Arc<Self>,
        ws: &WorkspaceId,
        worktree: Option<&str>,
    ) -> ApiResult<Arc<Engine>> {
        let e = self.engine(ws).await?;
        if let Some(w) = worktree
            && e.tree.roots().root(Some(w)).is_err()
            && validate_name(w).is_ok()
        {
            // At most every 2 s: a peer that names worktrees that do not exist must not keep git busy.
            let now = std::time::Instant::now();
            let due = {
                let mut t = lock(&e.looked_again);
                let due = t.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(2));
                if due {
                    *t = Some(now);
                }
                due
            };
            if due {
                self.files_roots_changed(ws).await;
            }
        }
        Ok(e)
    }

    /// The worktree list of a workspace changed: the roots and the watcher follow. Documents of a
    /// removed worktree are closed by the engine's next round.
    pub(crate) async fn files_roots_changed(self: &Arc<Self>, ws: &WorkspaceId) {
        let Some(e) = self.engine_now(ws) else { return };
        let Ok(folder) = self.folder_of(ws) else { return };
        let roots = match build_roots(&folder).await {
            Ok(r) => r,
            Err(err) => {
                eprintln!("smurg daemon: the worktrees of {ws} were not read again: {err}");
                return;
            }
        };
        e.tree.set_roots(roots.clone());
        lock(&e.watcher).take();
        let w = start_watcher(roots, e.files_tx.clone()).await;
        *lock(&e.watcher) = w;
    }

    /// A workspace leaves this machine: its open documents are written to their files first (what a
    /// person typed is kept in the project folder), then its watcher and engine stop.
    pub(crate) async fn files_forget(&self, ws: &WorkspaceId) {
        let Some(e) = lock(&self.files.engines).remove(ws) else {
            return;
        };
        e.docs.flush().await;
        lock(&e.watcher).take();
        lock(&self.files.remote).retain(|k, _| &k.0 != ws);
    }

    /// Writes every document with unsaved changes now (the daemon stops).
    pub(crate) async fn flush_files(&self) {
        let all: Vec<Arc<Engine>> = lock(&self.files.engines).values().cloned().collect();
        for e in all {
            e.docs.flush().await;
        }
    }

    // --- deliveries ----------------------------------------------------------------------------------

    /// Sends the engine's messages to their clients without waiting. A client whose queue is full is
    /// dropped from every document and told `closed`.
    pub(crate) fn deliver(&self, ws: WorkspaceId, dels: Vec<Delivery<Client>>) {
        if dels.is_empty() {
            return;
        }
        let mut slow: Vec<Client> = Vec::new();
        for del in dels {
            if slow.contains(&del.to) {
                continue;
            }
            let full = match &del.to {
                Client::App(c) => {
                    let Some(tx) = lock(&self.files.conns).get(c).cloned() else {
                        continue;
                    };
                    let (kind, data) = doc_kind(del.msg);
                    let Some(line) = doc_line(ws, self.machine_id(), del.file, kind, data) else {
                        continue;
                    };
                    matches!(tx.try_send(line), Err(mpsc::error::TrySendError::Full(_)))
                }
                Client::Peer(m) => {
                    let Some(h) = self.peer_handle(&ws, m) else {
                        continue;
                    };
                    let ev = PeerMsg::Ev(peer_event(del.file, del.msg));
                    matches!(h.out.try_send(ev), Err(mpsc::error::TrySendError::Full(_)))
                }
            };
            if full {
                slow.push(del.to);
            }
        }
        for c in slow {
            self.drop_slow_client(ws, c);
        }
    }

    fn drop_slow_client(&self, ws: WorkspaceId, c: Client) {
        let Some(e) = self.engine_now(&ws) else { return };
        let files = e.docs.files_of(&c);
        let more = e.docs.client_gone(&c);
        eprintln!("smurg daemon: a document client was too slow and was dropped ({c:?})");
        match &c {
            Client::App(id) => {
                if let Some(tx) = lock(&self.files.conns).get(id).cloned() {
                    let me = self.machine_id();
                    let lines: Vec<String> = files
                        .into_iter()
                        .filter_map(|f| doc_line(ws, me, f, DocEventKind::Closed, Vec::new()))
                        .collect();
                    tokio::spawn(async move {
                        for l in lines {
                            if !matches!(
                                tokio::time::timeout(CLOSED_NOTICE_TIMEOUT, tx.send(l)).await,
                                Ok(Ok(()))
                            ) {
                                break;
                            }
                        }
                    });
                }
            }
            Client::Peer(m) => {
                if let Some(h) = self.peer_handle(&ws, m) {
                    tokio::spawn(async move {
                        for file in files {
                            let ev = PeerMsg::Ev(PeerEvent::DocClosed { file });
                            if !matches!(
                                tokio::time::timeout(CLOSED_NOTICE_TIMEOUT, h.out.send(ev)).await,
                                Ok(Ok(()))
                            ) {
                                break;
                            }
                        }
                    });
                }
            }
        }
        self.deliver(ws, more);
    }

    /// The watcher saw changes: a `files` event here, `FilesChanged` to every peer that may read
    /// files (without the paths the secret rule keeps from peers).
    fn local_files_changed(&self, ws: WorkspaceId, ch: FilesChanged) {
        self.publish(Event::Files(FilesEvent {
            workspace: ws,
            machine: self.machine_id(),
            worktree: ch.worktree.clone(),
            paths: ch.paths.clone(),
        }));
        let paths: Vec<String> = ch.paths.into_iter().filter(|p| !is_secret_path(p)).collect();
        if paths.is_empty() {
            return;
        }
        let ev = PeerMsg::Ev(PeerEvent::FilesChanged {
            worktree: ch.worktree,
            paths,
        });
        for h in self.peer_handles(&ws) {
            if self
                .peer_role(&ws, &h.machine)
                .is_some_and(|r| r.allows(Capability::ReadFiles))
            {
                let _ = h.out.try_send(ev.clone());
            }
        }
    }

    /// A peer's files changed: a `files` event with that machine.
    pub(crate) fn remote_files_changed(
        &self,
        ws: &WorkspaceId,
        peer: MachineId,
        worktree: Option<String>,
        paths: Vec<String>,
    ) {
        if paths.len() > MAX_REMOTE_PATHS
            || worktree.as_deref().is_some_and(|w| validate_name(w).is_err())
            || paths.iter().any(|p| {
                p.len() > 4096
                    || !smurg_proto::types::is_clean_line(p, 4096)
                    || (!p.is_empty() && smurg_proto::types::validate_rel_path(p).is_err())
            })
        {
            return;
        }
        self.publish(Event::Files(FilesEvent {
            workspace: *ws,
            machine: peer,
            worktree,
            paths,
        }));
    }

    // --- connections and peers that go away -----------------------------------------------------------

    /// A local connection closed: it leaves every document it had open, here and on other machines.
    pub(crate) fn conn_gone(self: &Arc<Self>, id: ConnId) {
        if lock(&self.files.conns).remove(&id).is_none() {
            return;
        }
        let engines: Vec<Arc<Engine>> = lock(&self.files.engines).values().cloned().collect();
        for e in engines {
            let dels = e.docs.client_gone(&Client::App(id));
            self.deliver(e.ws, dels);
        }
        let mut left: Vec<(RemoteKey, RemoteConn, bool)> = Vec::new();
        {
            let mut r = lock(&self.files.remote);
            for (k, doc) in r.iter_mut() {
                if let Some(rc) = doc.conns.remove(&id) {
                    left.push((k.clone(), rc, doc.conns.is_empty()));
                }
            }
            r.retain(|_, d| !d.conns.is_empty());
        }
        for (key, rc, last) in left {
            self.remote_leave(key, rc, last);
        }
    }

    /// A local connection left a remote document: the other machine closes it for this machine when
    /// it was the last one here, and otherwise forgets its cursors.
    /// A connection leaves a document of another machine: that machine is told in the background.
    /// The answer is the task that tells it.
    fn remote_leave(
        self: &Arc<Self>,
        key: RemoteKey,
        rc: RemoteConn,
        last: bool,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let (ws, m, file) = key;
        let req = if last {
            PeerReq::DocClose { file }
        } else {
            let states: Vec<(u64, u32)> = rc.aw.into_iter().collect();
            let removal = awareness_removal(&states)?;
            self.remote_fan_out(&(ws, m, file.clone()), None, DocEventKind::Awareness, &removal);
            PeerReq::DocAwareness {
                file,
                update: removal,
            }
        };
        let d = self.clone();
        Some(tokio::spawn(async move {
            let _ = d.peer_call(&ws, &m, req, DOC_FORWARD_TIMEOUT).await;
        }))
    }

    /// A channel ended: the peer leaves this machine's documents; this machine's connections lose the
    /// documents they had open there (`closed`: they open them again when the machine is back).
    pub(crate) fn files_peer_gone(&self, ws: &WorkspaceId, peer: MachineId) {
        if let Some(e) = self.engine_now(ws) {
            let dels = e.docs.client_gone(&Client::Peer(peer));
            self.deliver(*ws, dels);
        }
        let gone: Vec<(FileRef, Vec<ConnId>)> = {
            let mut r = lock(&self.files.remote);
            let keys: Vec<RemoteKey> = r
                .keys()
                .filter(|(w, m, _)| w == ws && *m == peer)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| r.remove(&k).map(|d| (k.2, d.conns.into_keys().collect())))
                .collect()
        };
        for (file, conns) in gone {
            self.send_to_conns(*ws, peer, &file, &conns, DocEventKind::Closed, &[]);
        }
    }

    /// The role a peer's member has here now (`None`: not a machine of a member).
    fn peer_role(&self, ws: &WorkspaceId, m: &MachineId) -> Option<Role> {
        let st = self.state();
        let w = st.workspaces.get(ws)?;
        let user = &w.roster.machine(m)?.user_id;
        if Some(user) == w.my_user(&self.machine_id()).as_ref() {
            return Some(Role::Agent);
        }
        w.roster.member(user)?;
        Some(self.grant_of(w, user).role)
    }

    // --- remote documents this machine's connections have open ----------------------------------------

    fn send_to_conns(
        &self,
        ws: WorkspaceId,
        machine: MachineId,
        file: &FileRef,
        conns: &[ConnId],
        kind: DocEventKind,
        data: &[u8],
    ) -> Vec<ConnId> {
        let mut slow = Vec::new();
        let Some(line) = doc_line(ws, machine, file.clone(), kind, data.to_vec()) else {
            return slow;
        };
        for c in conns {
            let Some(tx) = lock(&self.files.conns).get(c).cloned() else {
                continue;
            };
            if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(line.clone()) {
                slow.push(*c);
            }
        }
        slow
    }

    /// Sends a message about a remote document to its connections here, but `except`; connections
    /// that are too slow leave it (and are told `closed`).
    fn remote_fan_out(&self, key: &RemoteKey, except: Option<ConnId>, kind: DocEventKind, data: &[u8]) {
        let conns: Vec<ConnId> = match lock(&self.files.remote).get(key) {
            Some(d) => d.conns.keys().copied().filter(|c| Some(*c) != except).collect(),
            None => return,
        };
        let slow = self.send_to_conns(key.0, key.1, &key.2, &conns, kind, data);
        if slow.is_empty() {
            return;
        }
        let mut r = lock(&self.files.remote);
        if let Some(d) = r.get_mut(key) {
            for c in &slow {
                d.conns.remove(c);
            }
        }
        // The other machine keeps this machine as a client while one connection is left; when none
        // is, the document stays open there until this machine's channel goes (a rare case).
        r.retain(|_, d| !d.conns.is_empty());
        drop(r);
        for c in slow {
            if let Some(tx) = lock(&self.files.conns).get(&c).cloned()
                && let Some(l) = doc_line(key.0, key.1, key.2.clone(), DocEventKind::Closed, Vec::new())
            {
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(CLOSED_NOTICE_TIMEOUT, tx.send(l)).await;
                });
            }
        }
    }

    /// A document event from a peer, for the connections here that opened that document there.
    pub(crate) fn remote_doc_event(&self, ws: &WorkspaceId, peer: MachineId, e: PeerEvent) {
        let (file, kind, data) = match e {
            PeerEvent::DocUpdate { file, update } => (file, DocEventKind::Update, update),
            PeerEvent::DocAwareness { file, update } => (file, DocEventKind::Awareness, update),
            PeerEvent::DocConflict { file, message } => (
                file,
                DocEventKind::Conflict,
                crate::peers::clip(&message).into_bytes(),
            ),
            PeerEvent::DocSaveFailed { file, message } => (
                file,
                DocEventKind::SaveFailed,
                crate::peers::clip(&message).into_bytes(),
            ),
            PeerEvent::DocSaved { file } => (file, DocEventKind::Saved, Vec::new()),
            PeerEvent::DocReloaded { file } => (file, DocEventKind::Reloaded, Vec::new()),
            PeerEvent::DocClosed { file } => {
                let gone = lock(&self.files.remote).remove(&(*ws, peer, file.clone()));
                if let Some(d) = gone {
                    let conns: Vec<ConnId> = d.conns.into_keys().collect();
                    self.send_to_conns(*ws, peer, &file, &conns, DocEventKind::Closed, &[]);
                }
                return;
            }
            _ => return,
        };
        self.remote_fan_out(&(*ws, peer, file), None, kind, &data);
    }

    // --- the local ops ---------------------------------------------------------------------------------

    /// `files.*` (owner auth; forwarded when the op names another machine).
    pub(crate) async fn files_op(self: &Arc<Self>, caller: &Caller, op: Op) -> ApiResult<serde_json::Value> {
        let t = Duration::from_secs(60);
        let empty = || ok(&Empty {});
        match op {
            Op::FilesList(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::FilesList {
                        dir: p.dir,
                        recursive: p.recursive,
                    };
                    return match self.peer_call(&ws, &m, req, t).await? {
                        PeerRes::Files(entries) => ok(&FilesListResult {
                            entries: clean_entries(m, entries),
                        }),
                        _ => Err(unexpected()),
                    };
                }
                let e = self.engine_for(&ws, p.dir.worktree.as_deref()).await?;
                let entries = e.tree.list(Role::Agent, p.dir, p.recursive).await.map_err(fe)?;
                ok(&FilesListResult { entries })
            }
            Op::FilesRead(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    return match self
                        .peer_call(&ws, &m, PeerReq::FilesRead { file: p.file }, t)
                        .await?
                    {
                        PeerRes::FileData {
                            data,
                            modified,
                            binary,
                        } => ok(&FilesReadResult {
                            data: Base64Bytes::new(data),
                            modified,
                            binary,
                        }),
                        _ => Err(unexpected()),
                    };
                }
                let e = self.engine_for(&ws, p.file.worktree.as_deref()).await?;
                let d = e.tree.read(Role::Agent, p.file).await.map_err(fe)?;
                ok(&FilesReadResult {
                    data: Base64Bytes::new(d.data),
                    modified: d.modified,
                    binary: d.binary,
                })
            }
            Op::FilesWrite(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::FilesWrite {
                        file: p.file,
                        data: p.data.into_inner(),
                        if_modified: p.if_modified,
                    };
                    return match self.peer_call(&ws, &m, req, t).await? {
                        PeerRes::FileWritten { modified } => ok(&FilesWriteResult { modified }),
                        _ => Err(unexpected()),
                    };
                }
                let e = self.engine_for(&ws, p.file.worktree.as_deref()).await?;
                let modified = e
                    .tree
                    .write(Role::Agent, p.file, p.data.into_inner(), p.if_modified)
                    .await
                    .map_err(fe)?;
                ok(&FilesWriteResult { modified })
            }
            Op::FilesCreate(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::FilesCreate {
                        file: p.file,
                        dir: p.dir,
                    };
                    self.peer_ok(&ws, &m, req).await?;
                    return empty();
                }
                let e = self.engine_for(&ws, p.file.worktree.as_deref()).await?;
                e.tree.create(Role::Agent, p.file, p.dir).await.map_err(fe)?;
                empty()
            }
            Op::FilesRename(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    let req = PeerReq::FilesRename {
                        from: p.from,
                        to: p.to,
                    };
                    self.peer_ok(&ws, &m, req).await?;
                    return empty();
                }
                let e = self.engine_for(&ws, p.from.worktree.as_deref()).await?;
                e.tree.rename(Role::Agent, p.from, p.to).await.map_err(fe)?;
                empty()
            }
            Op::FilesDelete(p) => {
                let ws = self.resolve_ws(caller, p.workspace)?;
                if let Some(m) = self.remote_target(&ws, p.machine)? {
                    self.peer_ok(&ws, &m, PeerReq::FilesDelete { file: p.file })
                        .await?;
                    return empty();
                }
                let e = self.engine_for(&ws, p.file.worktree.as_deref()).await?;
                e.tree.delete(Role::Agent, p.file).await.map_err(fe)?;
                empty()
            }
            _ => Err(ApiError::internal("not a files op")),
        }
    }

    async fn peer_ok(&self, ws: &WorkspaceId, m: &MachineId, req: PeerReq) -> ApiResult<()> {
        match self.peer_call(ws, m, req, Duration::from_secs(60)).await? {
            PeerRes::Ok => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// `doc.*`: answers on the connection itself (the reply, then the messages for others, in that
    /// order). Requests about another machine's document are queued to it in order and answered when
    /// its answer comes, without holding up the connection.
    pub(crate) async fn doc_op(
        self: &Arc<Self>,
        conn: &crate::api::Conn,
        caller: &Caller,
        rid: RequestId,
        op: Op,
    ) {
        let out = conn.out.clone();
        lock(&self.files.conns)
            .entry(conn.id)
            .or_insert_with(|| out.clone());
        let r = self.doc_op_inner(conn.id, caller, rid.clone(), op).await;
        match r {
            Ok(DocAnswer::Now(v, after)) => {
                let _ = out.send(crate::api::respond(rid, Ok(v))).await;
                match after {
                    After::Nothing => {}
                    After::Deliver(ws, dels) => self.deliver(ws, dels),
                    After::Lines(lines) => {
                        for l in lines {
                            let _ = out.try_send(l);
                        }
                    }
                }
            }
            Ok(DocAnswer::Later) => {}
            Err(e) => {
                let _ = out.send(crate::api::respond(rid, Err(e))).await;
            }
        }
    }

    async fn doc_op_inner(
        self: &Arc<Self>,
        id: ConnId,
        caller: &Caller,
        rid: RequestId,
        op: Op,
    ) -> ApiResult<DocAnswer> {
        let me = Client::App(id);
        let owner = Role::Agent;
        let empty = || ok(&Empty {});
        match op {
            Op::DocOpen(DocOpenParams {
                workspace,
                machine,
                file,
            }) => {
                let ws = self.resolve_ws(caller, workspace)?;
                if let Some(m) = self.remote_target(&ws, machine)? {
                    return self.remote_open(id, ws, m, file).await;
                }
                let e = self.engine_for(&ws, file.worktree.as_deref()).await?;
                let o = e.docs.open(me, owner, file).await.map_err(fe)?;
                let v = ok(&DocOpenResult {
                    state: Base64Bytes::new(o.state),
                    writable: o.writable,
                })?;
                Ok(DocAnswer::Now(v, After::Deliver(ws, o.deliveries)))
            }
            Op::DocSync(DocSyncParams {
                workspace,
                machine,
                file,
                message,
            }) => {
                let ws = self.resolve_ws(caller, workspace)?;
                let message = message.into_inner();
                if let Some(m) = self.remote_target(&ws, machine)? {
                    let key = (ws, m, file.clone());
                    if self.remote_has(&key, id)
                        && let Some(u) = sync_message_update(&message)
                    {
                        self.remote_fan_out(&key, Some(id), DocEventKind::Update, &u);
                    }
                    return self
                        .forward_later(id, rid, ws, m, PeerReq::DocSync { file, message }, |r| match r {
                            PeerRes::DocSync { message } => ok(&DocSyncResult {
                                message: message.map(Base64Bytes::new),
                            }),
                            _ => Err(unexpected()),
                        })
                        .await;
                }
                let e = self.engine_now(&ws).ok_or_else(not_open)?;
                let r = e.docs.sync(&me, owner, &file, &message).map_err(fe)?;
                let v = ok(&DocSyncResult {
                    message: r.reply.map(Base64Bytes::new),
                })?;
                Ok(DocAnswer::Now(v, After::Deliver(ws, r.deliveries)))
            }
            Op::DocUpdate(DocUpdateParams {
                workspace,
                machine,
                file,
                update,
            }) => {
                let ws = self.resolve_ws(caller, workspace)?;
                let update = update.into_inner();
                if let Some(m) = self.remote_target(&ws, machine)? {
                    let key = (ws, m, file.clone());
                    if self.remote_has(&key, id) {
                        self.remote_fan_out(&key, Some(id), DocEventKind::Update, &update);
                    }
                    return self
                        .forward_later(id, rid, ws, m, PeerReq::DocUpdate { file, update }, ok_empty)
                        .await;
                }
                let e = self.engine_now(&ws).ok_or_else(not_open)?;
                let dels = e.docs.update(&me, owner, &file, &update).map_err(fe)?;
                Ok(DocAnswer::Now(empty()?, After::Deliver(ws, dels)))
            }
            Op::DocAwareness(DocAwarenessParams {
                workspace,
                machine,
                file,
                update,
            }) => {
                let ws = self.resolve_ws(caller, workspace)?;
                let update = update.into_inner();
                if let Some(m) = self.remote_target(&ws, machine)? {
                    let key = (ws, m, file.clone());
                    if update.len() > 64 * 1024 {
                        return Err(ApiError::too_large("awareness update too large"));
                    }
                    let entries = awareness_entries(&update).map_err(fe)?;
                    let known = {
                        let mut r = lock(&self.files.remote);
                        match r.get_mut(&key).and_then(|d| d.conns.get_mut(&id)) {
                            Some(rc) => {
                                for en in &entries {
                                    if en.removed {
                                        rc.aw.remove(&en.id);
                                    } else {
                                        rc.aw.insert(en.id, en.clock);
                                    }
                                }
                                // Bounded like the other machine bounds it.
                                while rc.aw.len() > AWARENESS_BURST as usize {
                                    rc.aw.pop_first();
                                }
                                rc.last_aw = (!rc.aw.is_empty()).then(|| update.clone());
                                true
                            }
                            None => false,
                        }
                    };
                    if known {
                        self.remote_fan_out(&key, Some(id), DocEventKind::Awareness, &update);
                    }
                    return self
                        .forward_later(id, rid, ws, m, PeerReq::DocAwareness { file, update }, ok_empty)
                        .await;
                }
                let e = self.engine_now(&ws).ok_or_else(not_open)?;
                let dels = e.docs.awareness(&me, owner, &file, &update).map_err(fe)?;
                Ok(DocAnswer::Now(empty()?, After::Deliver(ws, dels)))
            }
            Op::DocClose(DocCloseParams {
                workspace,
                machine,
                file,
            }) => {
                let ws = self.resolve_ws(caller, workspace)?;
                if let Some(m) = self.remote_target(&ws, machine)? {
                    let key = (ws, m, file);
                    let left = {
                        let mut r = lock(&self.files.remote);
                        let left = r
                            .get_mut(&key)
                            .and_then(|d| d.conns.remove(&id).map(|rc| (rc, d.conns.is_empty())));
                        if left.as_ref().is_some_and(|(_, last)| *last) {
                            r.remove(&key);
                        }
                        left
                    };
                    if let Some((rc, last)) = left
                        && let Some(told) = self.remote_leave(key, rc, last)
                    {
                        // The answer waits a moment for the other machine to know: an open that follows
                        // this close at once (a tab closed, another opened) must not be counted there
                        // while this document still is, which could refuse it at the limit.
                        let _ = tokio::time::timeout(DOC_CLOSE_WAIT, told).await;
                    }
                    return Ok(DocAnswer::Now(empty()?, After::Nothing));
                }
                let dels = match self.engine_now(&ws) {
                    Some(e) => e.docs.close(&me, &file),
                    None => Vec::new(),
                };
                Ok(DocAnswer::Now(empty()?, After::Deliver(ws, dels)))
            }
            _ => Err(ApiError::internal("not a doc op")),
        }
    }

    fn remote_has(&self, key: &RemoteKey, id: ConnId) -> bool {
        lock(&self.files.remote)
            .get(key)
            .is_some_and(|d| d.conns.contains_key(&id))
    }

    /// `doc.open` of another machine's document: this connection joins the document here first (so
    /// the events that follow the answer reach it), then the other machine is asked; the cursors of
    /// the other connections here follow the answer.
    async fn remote_open(
        self: &Arc<Self>,
        id: ConnId,
        ws: WorkspaceId,
        m: MachineId,
        file: FileRef,
    ) -> ApiResult<DocAnswer> {
        let key = (ws, m, file.clone());
        let added = {
            let mut r = lock(&self.files.remote);
            let d = r.entry(key.clone()).or_default();
            match d.conns.entry(id) {
                std::collections::btree_map::Entry::Occupied(_) => false,
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(RemoteConn::default());
                    true
                }
            }
        };
        let res = self
            .peer_call(&ws, &m, PeerReq::DocOpen { file }, DOC_FORWARD_TIMEOUT)
            .await;
        let (state, writable) = match res {
            Ok(PeerRes::DocOpened { state, writable }) => (state, writable),
            other => {
                if added {
                    let mut r = lock(&self.files.remote);
                    if let Some(d) = r.get_mut(&key) {
                        d.conns.remove(&id);
                        if d.conns.is_empty() {
                            r.remove(&key);
                        }
                    }
                }
                return Err(match other {
                    Err(e) => e,
                    Ok(_) => unexpected(),
                });
            }
        };
        let v = ok(&DocOpenResult {
            state: Base64Bytes::new(state),
            writable,
        })?;
        // The cursors of the other connections here: the other machine sees them as this machine's,
        // so they are not in what it sends.
        let lines: Vec<String> = lock(&self.files.remote)
            .get(&key)
            .map(|d| {
                d.conns
                    .iter()
                    .filter(|(c, _)| **c != id)
                    .filter_map(|(_, rc)| rc.last_aw.clone())
                    .filter_map(|a| doc_line(ws, m, key.2.clone(), DocEventKind::Awareness, a))
                    .collect()
            })
            .unwrap_or_default();
        Ok(DocAnswer::Now(v, After::Lines(lines)))
    }

    /// Queues a request to another machine now (in this connection's order) and answers it when the
    /// machine does.
    async fn forward_later(
        self: &Arc<Self>,
        id: ConnId,
        rid: RequestId,
        ws: WorkspaceId,
        m: MachineId,
        req: PeerReq,
        map: fn(PeerRes) -> ApiResult<serde_json::Value>,
    ) -> ApiResult<DocAnswer> {
        let h: Arc<PeerHandle> = self
            .peer_handle(&ws, &m)
            .ok_or_else(|| self.offline_error(&ws, &m))?;
        let pending = h.send_req(req).await?;
        let Some(out) = lock(&self.files.conns).get(&id).cloned() else {
            return Ok(DocAnswer::Later);
        };
        tokio::spawn(async move {
            let r = h.wait(pending, DOC_FORWARD_TIMEOUT).await.and_then(map);
            let _ = tokio::time::timeout(CLOSED_NOTICE_TIMEOUT, out.send(crate::api::respond(rid, r))).await;
        });
        Ok(DocAnswer::Later)
    }

    // --- serving peers -----------------------------------------------------------------------------------

    /// `Files*` and `DocOpen` from a peer whose grant was checked; `role` is that grant's role now.
    pub(crate) async fn serve_files(
        self: &Arc<Self>,
        ws: &WorkspaceId,
        peer: MachineId,
        role: Role,
        body: PeerReq,
    ) -> (Result<PeerRes, PeerError>, Vec<Delivery<Client>>) {
        let api = |e: ApiError| PeerError::new(e.code, e.message);
        let access = Access::peer(role);
        let wt = match &body {
            PeerReq::FilesList { dir, .. } => dir.worktree.clone(),
            PeerReq::FilesRead { file }
            | PeerReq::FilesWrite { file, .. }
            | PeerReq::FilesCreate { file, .. }
            | PeerReq::FilesDelete { file }
            | PeerReq::DocOpen { file } => file.worktree.clone(),
            PeerReq::FilesRename { from, .. } => from.worktree.clone(),
            _ => None,
        };
        let e = match self.engine_for(ws, wt.as_deref()).await {
            Ok(e) => e,
            Err(err) => return (Err(api(err)), Vec::new()),
        };
        let r = match body {
            PeerReq::FilesList { dir, recursive } => {
                e.tree.list(access, dir, recursive).await.map(PeerRes::Files)
            }
            PeerReq::FilesRead { file } => e.tree.read(access, file).await.map(|d| PeerRes::FileData {
                data: d.data,
                modified: d.modified,
                binary: d.binary,
            }),
            PeerReq::FilesWrite {
                file,
                data,
                if_modified,
            } => e
                .tree
                .write(access, file, data, if_modified)
                .await
                .map(|modified| PeerRes::FileWritten { modified }),
            PeerReq::FilesCreate { file, dir } => e.tree.create(access, file, dir).await.map(|_| PeerRes::Ok),
            PeerReq::FilesRename { from, to } => e.tree.rename(access, from, to).await.map(|_| PeerRes::Ok),
            PeerReq::FilesDelete { file } => e.tree.delete(access, file).await.map(|_| PeerRes::Ok),
            PeerReq::DocOpen { file } => {
                match e
                    .docs
                    .open_limited(Client::Peer(peer), access, file, Some(MAX_PEER_DOCS))
                    .await
                {
                    Ok(o) => {
                        return (
                            Ok(PeerRes::DocOpened {
                                state: o.state,
                                writable: o.writable,
                            }),
                            o.deliveries,
                        );
                    }
                    Err(err) => Err(err),
                }
            }
            _ => {
                return (
                    Err(PeerError::new(ErrorCode::Internal, "not a files request")),
                    Vec::new(),
                );
            }
        };
        (r.map_err(pe), Vec::new())
    }

    /// `DocSync`, `DocUpdate`, `DocAwareness`, `DocClose` from a peer, served by its channel actor in
    /// the order they came: the grant check first, then the rate limit, then the engine.
    pub(crate) fn serve_doc_now(self: Arc<Self>, h: &Arc<PeerHandle>, id: u64, body: PeerReq) {
        let ws = h.ws;
        let (result, dels) = match self.peer_grant_check(&ws, &h.machine, &body) {
            Err(e) => (Err(e), Vec::new()),
            Ok(role) => self.doc_request(h, role, body),
        };
        let res = PeerMsg::Res { id, result };
        if let Err(mpsc::error::TrySendError::Full(res)) = h.out.try_send(res) {
            let h = h.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(CLOSED_NOTICE_TIMEOUT, h.out.send(res)).await;
            });
        }
        self.deliver(ws, dels);
    }

    fn doc_request(
        &self,
        h: &Arc<PeerHandle>,
        role: Role,
        body: PeerReq,
    ) -> (Result<PeerRes, PeerError>, Vec<Delivery<Client>>) {
        let me = Client::Peer(h.machine);
        let slow_down = || {
            PeerError::new(
                ErrorCode::Unavailable,
                "too many document messages from your machine: slow down",
            )
        };
        let engine = self.engine_now(&h.ws);
        let not_open = || PeerError::new(ErrorCode::NotFound, "the document is not open: open it first");
        match body {
            PeerReq::DocSync { file, message } => {
                if !lock(&h.doc_rate).take() {
                    return (Err(slow_down()), Vec::new());
                }
                let Some(e) = engine else {
                    return (Err(not_open()), Vec::new());
                };
                match e.docs.sync(&me, role, &file, &message) {
                    Ok(r) => (Ok(PeerRes::DocSync { message: r.reply }), r.deliveries),
                    Err(err) => (Err(pe(err)), Vec::new()),
                }
            }
            PeerReq::DocUpdate { file, update } => {
                if !lock(&h.doc_rate).take() {
                    return (Err(slow_down()), Vec::new());
                }
                let Some(e) = engine else {
                    return (Err(not_open()), Vec::new());
                };
                match e.docs.update(&me, role, &file, &update) {
                    Ok(d) => (Ok(PeerRes::Ok), d),
                    Err(err) => (Err(pe(err)), Vec::new()),
                }
            }
            PeerReq::DocAwareness { file, update } => {
                if !lock(&h.awareness_rate).take() {
                    return (Err(slow_down()), Vec::new());
                }
                let Some(e) = engine else {
                    return (Err(not_open()), Vec::new());
                };
                match e.docs.awareness(&me, role, &file, &update) {
                    Ok(d) => (Ok(PeerRes::Ok), d),
                    Err(err) => (Err(pe(err)), Vec::new()),
                }
            }
            PeerReq::DocClose { file } => {
                let d = engine.map(|e| e.docs.close(&me, &file)).unwrap_or_default();
                (Ok(PeerRes::Ok), d)
            }
            _ => (
                Err(PeerError::new(ErrorCode::Internal, "not a document message")),
                Vec::new(),
            ),
        }
    }
}

fn not_open() -> ApiError {
    ApiError::not_found("the document is not open: open it first")
}

fn ok_empty(r: PeerRes) -> ApiResult<serde_json::Value> {
    match r {
        PeerRes::Ok => ok(&Empty {}),
        _ => Err(unexpected()),
    }
}

/// How a `doc.*` op answers.
enum DocAnswer {
    /// Now, then what follows the answer.
    Now(serde_json::Value, After),
    /// Later, from a task (a request to another machine).
    Later,
}

/// What follows a `doc.*` answer.
enum After {
    Nothing,
    /// The engine's messages for the clients.
    Deliver(WorkspaceId, Vec<Delivery<Client>>),
    /// Event lines for the connection that asked.
    Lines(Vec<String>),
}

/// A peer's file listing without the entries whose path is not a clean relative path (control or
/// bidirectional characters, `..`): such a name is never shown. Dropped entries are logged.
pub(crate) fn clean_entries(
    peer: MachineId,
    entries: Vec<smurg_proto::types::FileEntry>,
) -> Vec<smurg_proto::types::FileEntry> {
    entries
        .into_iter()
        .filter(|e| {
            let ok = e.path.len() <= 4096
                && smurg_proto::types::is_clean_line(&e.path, 4096)
                && smurg_proto::types::validate_rel_path(&e.path).is_ok();
            if !ok {
                eprintln!("smurg daemon: dropped a file entry of {peer} with a bad name");
            }
            ok
        })
        .collect()
}
