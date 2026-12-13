//! The shared editor's documents: one `yrs` document per open text file, holding a `Y.Text` named
//! [`TEXT_NAME`] (`"content"`, the name the UI binds Monaco to with y-monaco).
//!
//! # Shape
//!
//! [`Docs`] is driven by the caller. Every request method returns what must be sent, as values:
//! the reply for the caller plus a list of [`Delivery`] (who gets which [`DocMsg`]). Things that happen
//! without a request (a file changed on disk and was merged, a both-changed conflict, a document closed
//! because its file was deleted, a save that failed) come out of the one bounded
//! `mpsc::Receiver<Delivery<C>>` that [`Docs::new`] returns. The daemon forwards both the same way.
//!
//! `C` is the daemon's client key (for example `enum Client { App(ConnId), Peer(MachineId) }`): any
//! `Clone + Eq + Ord + Hash + Debug + Send + Sync + 'static` type. A remote machine is one client however
//! many windows it has open; its daemon fans the events out to them.
//!
//! # Wire format
//!
//! - `open` returns the whole state as one Yjs v1 update (`Y.encodeStateAsUpdate`). A client starts a
//!   **fresh** `Y.Doc` for every open and applies it: a document dropped after its idle time and loaded
//!   again has new item ids, so an old `Y.Doc` must not be merged into it.
//! - `sync` takes a y-protocols sync message (`y-protocols/sync`: `writeSyncStep1`, `writeSyncStep2`,
//!   `writeUpdate`; `varUint(type) ‖ varUint8Array(payload)`, without y-websocket's outer message type)
//!   and answers step 1 with step 2. These are `yrs::sync::SyncMessage`'s v1 encoding.
//! - `update` takes a Yjs v1 update. [`DocMsg::Update`] carries a Yjs v1 update (apply with
//!   `Y.applyUpdate`).
//! - `awareness` relays `y-protocols/awareness` updates (`encodeAwarenessUpdate`) unchanged.
//!
//! # Disk
//!
//! A change is written to the file [`DocsConfig::save_delay`] after the last change (atomic write
//! through the path guard), only when the text differs from what is on disk. The file is checked every
//! [`DocsConfig::tick`] (a `stat`; read only when it changed): when it changed and the document has no
//! unsaved changes, the new text is merged as a minimal diff in one transaction (cursors survive); when
//! both changed, the document wins and [`DocMsg::Conflict`] goes to the clients once. A deleted file
//! closes a document without unsaved edits ([`DocMsg::Closed`]); a document with unsaved edits stays
//! open, its clients get [`DocMsg::Conflict`] once ([`GONE_MESSAGE`]) and the next save writes the file
//! again when its folder still exists (the same for a worktree removed from the roots). The text is the
//! file's bytes as UTF-8, unchanged: line endings and a missing final newline stay as the file has them. A document without clients is saved
//! and dropped after [`DocsConfig::idle_drop`].

use crate::error::{FilesError, Result};
use crate::guard::Located;
use crate::textdiff;
use crate::tree::{
    Access, FileTree, Fingerprint, blocking, fingerprint, read_located, require, stat_located, unchanged,
    write_located,
};
use smurg_proto::peer::MAX_FILE_BYTES;
use smurg_proto::types::{Capability, FileRef, Role};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;
use std::hash::Hash;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use yrs::sync::SyncMessage;
use yrs::sync::awareness::{AwarenessUpdate, AwarenessUpdateEntry};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{ClientID, Doc, GetString, ReadTxn, StateVector, Text, TextRef, Transact, Update, WriteTxn};

/// The name of the shared text in every document. The UI binds Monaco to `doc.getText("content")`.
pub const TEXT_NAME: &str = "content";

/// A client key: how the daemon names a connection or a peer.
pub trait ClientKey: Clone + Eq + Ord + Hash + Debug + Send + Sync + 'static {}
impl<T: Clone + Eq + Ord + Hash + Debug + Send + Sync + 'static> ClientKey for T {}

/// Limits and timings.
#[derive(Debug, Clone)]
pub struct DocsConfig {
    /// Write the file this long after the last change (1 s).
    pub save_delay: Duration,
    /// Drop a document without clients after this long (it is saved first) (10 s).
    pub idle_drop: Duration,
    /// How often the disk is checked and saves are due (100 ms).
    pub tick: Duration,
    /// Open documents at most (64).
    pub max_docs: usize,
    /// Clients per document at most (32).
    pub max_clients_per_doc: usize,
    /// The largest update or sync message (the file limit plus 64 KiB).
    pub max_update_bytes: usize,
    /// The largest awareness update (64 KiB).
    pub max_awareness_bytes: usize,
    /// Awareness client ids one client may announce per document (8).
    pub max_awareness_ids_per_client: usize,
    /// Capacity of the background delivery channel (1024).
    pub channel_capacity: usize,
}

impl Default for DocsConfig {
    fn default() -> Self {
        DocsConfig {
            save_delay: Duration::from_secs(1),
            idle_drop: Duration::from_secs(10),
            tick: Duration::from_millis(100),
            max_docs: 64,
            max_clients_per_doc: 32,
            max_update_bytes: MAX_FILE_BYTES + 64 * 1024,
            max_awareness_bytes: 64 * 1024,
            max_awareness_ids_per_client: 8,
            channel_capacity: 1024,
        }
    }
}

/// What one client receives about one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocMsg {
    /// A Yjs v1 update (local `doc` event kind `update`, `PeerEvent::DocUpdate`).
    Update(Vec<u8>),
    /// A y-protocols awareness update (kind `awareness`, `PeerEvent::DocAwareness`).
    Awareness(Vec<u8>),
    /// The file changed on disk while the document had unsaved changes; the document's text was kept
    /// and is written over the file. Sent once per such episode (kind `conflict`).
    Conflict(String),
    /// Writing the file failed (for example the text grew over the file size limit). Sent once until a
    /// save succeeds (kind `save_failed`).
    SaveFailed(String),
    /// The document's text is on disk now: after a write, or when the unsaved changes came back to the
    /// text the file has (kind `saved`). To every client of the document.
    Saved,
    /// The document took a change made to the file on disk; the [`DocMsg::Update`] with the change
    /// comes first (kind `reloaded`). To every client of the document.
    Reloaded,
    /// The document was closed by this machine (its file was deleted, or it became binary); the
    /// client must forget it (kind `closed`).
    Closed,
}

/// One message to one client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery<C> {
    /// The client.
    pub to: C,
    /// The file as that client named it when it opened the document.
    pub file: FileRef,
    /// The message.
    pub msg: DocMsg,
}

/// The answer to [`Docs::open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocOpened<C> {
    /// The whole state as one Yjs v1 update (`DocOpenResult::state`, `PeerRes::DocOpened::state`).
    pub state: Vec<u8>,
    /// The caller may edit (`DocOpenResult::writable`).
    pub writable: bool,
    /// For the opener: the current awareness states of the other clients (one awareness update).
    pub deliveries: Vec<Delivery<C>>,
}

/// The answer to [`Docs::sync`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReply<C> {
    /// The answer sync message for the caller (`DocSyncResult::message`).
    pub reply: Option<Vec<u8>>,
    /// For the other clients.
    pub deliveries: Vec<Delivery<C>>,
}

struct ClientEntry {
    file: FileRef,
    aw_ids: BTreeSet<u64>,
    /// The client may edit (its role, and the tool configuration rule for the path it opened).
    writable: bool,
}

struct AwState<C> {
    owner: C,
    clock: u32,
    json: Arc<str>,
}

struct DocState<C> {
    loc: Located,
    doc: Doc,
    text: TextRef,
    clients: BTreeMap<C, ClientEntry>,
    aw: HashMap<u64, AwState<C>>,
    /// The text as last read from or written to the file.
    disk_text: String,
    disk_fp: Fingerprint,
    /// Bumped on every change by a client; `saved_rev == rev` means nothing unsaved.
    rev: u64,
    saved_rev: u64,
    last_change: Instant,
    idle_since: Option<Instant>,
    conflict_reported: bool,
    save_failed_reported: bool,
    /// Set when a disk change arrived while unsaved: save now, whatever the delay.
    save_now: bool,
    /// The file disappeared (or its folder stopped being a root) while the document had unsaved
    /// edits: the next save writes the file again (when its folder still exists).
    gone: bool,
}

impl<C: ClientKey> DocState<C> {
    fn text_now(&self) -> String {
        let txn = self.doc.transact();
        self.text.get_string(&txn)
    }

    fn unsaved(&self) -> bool {
        self.rev != self.saved_rev
    }

    fn to_all(&self, msg: DocMsg) -> Vec<Delivery<C>> {
        self.clients
            .iter()
            .map(|(c, e)| Delivery {
                to: c.clone(),
                file: e.file.clone(),
                msg: msg.clone(),
            })
            .collect()
    }

    fn to_others(&self, except: &C, msg: DocMsg) -> Vec<Delivery<C>> {
        self.clients
            .iter()
            .filter(|(c, _)| *c != except)
            .map(|(c, e)| Delivery {
                to: c.clone(),
                file: e.file.clone(),
                msg: msg.clone(),
            })
            .collect()
    }

    /// Removes a client and returns the awareness removal for the others (if it had states).
    fn remove_client(&mut self, client: &C) -> Vec<Delivery<C>> {
        let Some(entry) = self.clients.remove(client) else {
            return Vec::new();
        };
        if self.clients.is_empty() {
            self.idle_since = Some(Instant::now());
        }
        let mut removal = AwarenessUpdate {
            clients: HashMap::new(),
        };
        for id in entry.aw_ids {
            if let Some(st) = self.aw.remove(&id) {
                removal.clients.insert(
                    ClientID::new(id),
                    AwarenessUpdateEntry {
                        clock: st.clock.wrapping_add(1),
                        json: Arc::from("null"),
                    },
                );
            }
        }
        if removal.clients.is_empty() {
            return Vec::new();
        }
        self.to_all(DocMsg::Awareness(removal.encode_v1()))
    }

    /// The current awareness states of everyone but `except`, as one update.
    fn awareness_snapshot(&self, except: &C) -> Option<Vec<u8>> {
        let mut u = AwarenessUpdate {
            clients: HashMap::new(),
        };
        for (id, st) in &self.aw {
            if st.owner != *except {
                u.clients.insert(
                    ClientID::new(*id),
                    AwarenessUpdateEntry {
                        clock: st.clock,
                        json: st.json.clone(),
                    },
                );
            }
        }
        (!u.clients.is_empty()).then(|| u.encode_v1())
    }
}

struct State<C> {
    docs: HashMap<Located, DocState<C>>,
    /// How each client named each document it opened.
    refs: HashMap<(C, FileRef), Located>,
}

impl<C: ClientKey> State<C> {
    fn doc_of(&mut self, client: &C, file: &FileRef) -> Result<(&Located, &mut DocState<C>)> {
        let key = self
            .refs
            .get(&(client.clone(), file.clone()))
            .ok_or_else(|| FilesError::not_found("the document is not open: open it first"))?;
        let doc = self
            .docs
            .get_mut(key)
            .ok_or_else(|| FilesError::not_found("the document is not open: open it first"))?;
        Ok((key, doc))
    }

    fn drop_doc(&mut self, key: &Located) -> Option<DocState<C>> {
        let d = self.docs.remove(key)?;
        self.refs.retain(|_, v| v != key);
        Some(d)
    }
}

struct Shared<C> {
    tree: Arc<FileTree>,
    cfg: DocsConfig,
    state: Mutex<State<C>>,
    out: mpsc::Sender<Delivery<C>>,
}

impl<C> Shared<C> {
    fn lock(&self) -> MutexGuard<'_, State<C>> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }
}

/// The document engine of one workspace on this machine.
pub struct Docs<C: ClientKey> {
    shared: Arc<Shared<C>>,
    driver: tokio::task::JoinHandle<()>,
}

impl<C: ClientKey> Drop for Docs<C> {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

/// The file's text, or why it cannot be a document.
fn load(loc: &Located) -> Result<(String, Fingerprint)> {
    let st = stat_located(loc)?.ok_or_else(|| FilesError::not_found("the file does not exist"))?;
    let data = read_located(loc)?;
    if data.binary {
        return Err(FilesError::bad("not a text file (binary or not UTF-8)"));
    }
    let text = String::from_utf8(data.data).map_err(|_| FilesError::bad("not a text file (not UTF-8)"))?;
    // Re-stat: a change between the stat and the read shows up at the next check.
    let st2 = stat_located(loc)?.unwrap_or(st);
    Ok((text, fingerprint(&st2)))
}

fn new_doc(text: &str) -> (Doc, TextRef) {
    let doc = Doc::new();
    let t = doc.get_or_insert_text(TEXT_NAME);
    {
        let mut txn = doc.transact_mut();
        if !text.is_empty() {
            t.insert(&mut txn, 0, text);
        }
    }
    (doc, t)
}

/// True when an update brings nothing new to the document (a viewer's sync step 2 after it received
/// the state carries the delete set, which is already applied).
fn is_noop(doc: &Doc, u: &Update) -> bool {
    let txn = doc.transact();
    if u.extends(&txn.state_vector()) {
        return false;
    }
    let ours = txn.snapshot().delete_set;
    u.delete_set().diff(&ours).iter().all(|(_, r)| r.is_empty())
}

enum Applied {
    /// The integrated part, as an update for the others (`None`: nothing new).
    Ok(Option<Vec<u8>>),
    /// Part of it depended on state this document does not have (dropped); the integrated part.
    Pending(Option<Vec<u8>>),
}

/// Applies a remote update in one transaction. A panic inside `yrs` is caught (`Err`).
fn apply(doc: &Doc, u: Update) -> std::result::Result<std::result::Result<Applied, String>, ()> {
    catch_unwind(AssertUnwindSafe(|| {
        let mut txn = doc.transact_mut();
        if let Err(e) = txn.apply_update(u) {
            return Err(e.to_string());
        }
        let pending = txn.has_missing_updates();
        if pending {
            let _ = txn.prune_pending();
        }
        let changed = txn.before_state() != txn.after_state() || !txn.delete_set().is_empty();
        let out = changed.then(|| txn.encode_update_v1());
        Ok(if pending {
            Applied::Pending(out)
        } else {
            Applied::Ok(out)
        })
    }))
    .map_err(|_| ())
}

impl<C: ClientKey> Docs<C> {
    /// A new engine over `tree`, with its background driver (call inside a tokio runtime). The receiver
    /// carries the deliveries that happen without a request; the daemon must drain it.
    pub fn new(tree: Arc<FileTree>, cfg: DocsConfig) -> (Docs<C>, mpsc::Receiver<Delivery<C>>) {
        let (tx, rx) = mpsc::channel(cfg.channel_capacity.max(1));
        let shared = Arc::new(Shared {
            tree,
            cfg,
            state: Mutex::new(State {
                docs: HashMap::new(),
                refs: HashMap::new(),
            }),
            out: tx,
        });
        let weak = Arc::downgrade(&shared);
        let tick = shared.cfg.tick;
        let driver = tokio::spawn(drive(weak, tick));
        (Docs { shared, driver }, rx)
    }

    /// The file tree (the same roots and guard as the documents).
    pub fn tree(&self) -> &Arc<FileTree> {
        &self.shared.tree
    }

    /// `doc.open` / `DocOpen` (`viewer`). Loads the file on the first open; refuses folders, binary
    /// and non-UTF-8 files (`bad_request`) and files over the size limit (`too_large`). Opening again
    /// is harmless (the full state is returned again). With [`Access::hide_secrets`] the secret rule
    /// applies to the path.
    pub async fn open(&self, client: C, access: impl Into<Access>, file: FileRef) -> Result<DocOpened<C>> {
        self.open_limited(client, access, file, None).await
    }

    /// [`Docs::open`], refused with `too_large` when the client has `limit` other documents open (a
    /// limit per peer machine; the check and the open are one step).
    pub async fn open_limited(
        &self,
        client: C,
        access: impl Into<Access>,
        file: FileRef,
        limit: Option<usize>,
    ) -> Result<DocOpened<C>> {
        let access = access.into();
        let role = access.role;
        require(role, Capability::ReadFiles)?;
        let roots = self.shared.tree.roots();
        let f2 = file.clone();
        let loc = blocking(move || crate::tree::locate_as(&roots, &f2, true, access.hide_secrets)).await?;
        // Tool configuration opens read-only for a caller the rule applies to (the named path and the
        // resolved one are both checked).
        let writable = access.may_change(&file.path, &loc);
        if let Some(opened) = self.attach(&client, &file, &loc, writable, limit)? {
            return Ok(opened);
        }
        self.check_limit(&client, &loc, limit)?;
        if self.shared.lock().docs.len() >= self.shared.cfg.max_docs {
            return Err(FilesError::too_large("too many open documents on this machine"));
        }
        let l2 = loc.clone();
        let (text, fp) = blocking(move || load(&l2)).await?;
        {
            let mut st = self.shared.lock();
            if !st.docs.contains_key(&loc) {
                if st.docs.len() >= self.shared.cfg.max_docs {
                    return Err(FilesError::too_large("too many open documents on this machine"));
                }
                let (doc, t) = new_doc(&text);
                st.docs.insert(
                    loc.clone(),
                    DocState {
                        loc: loc.clone(),
                        doc,
                        text: t,
                        clients: BTreeMap::new(),
                        aw: HashMap::new(),
                        disk_text: text,
                        disk_fp: fp,
                        rev: 0,
                        saved_rev: 0,
                        last_change: Instant::now(),
                        idle_since: None,
                        conflict_reported: false,
                        save_failed_reported: false,
                        save_now: false,
                        gone: false,
                    },
                );
            }
        }
        self.attach(&client, &file, &loc, writable, limit)?
            .ok_or_else(|| FilesError::internal("the document went away while it was opened"))
    }

    fn check_limit(&self, client: &C, loc: &Located, limit: Option<usize>) -> Result<()> {
        limit_check(&self.shared.lock(), client, loc, limit)
    }

    /// Adds the client to an open document; `None` when the document is not open.
    fn attach(
        &self,
        client: &C,
        file: &FileRef,
        loc: &Located,
        writable: bool,
        limit: Option<usize>,
    ) -> Result<Option<DocOpened<C>>> {
        let mut st = self.shared.lock();
        let max_clients = self.shared.cfg.max_clients_per_doc;
        if !st.docs.contains_key(loc) {
            return Ok(None);
        }
        limit_check(&st, client, loc, limit)?;
        let Some(d) = st.docs.get_mut(loc) else {
            return Ok(None);
        };
        if !d.clients.contains_key(client) && d.clients.len() >= max_clients {
            return Err(FilesError::too_large("too many clients on this document"));
        }
        match d.clients.get_mut(client) {
            Some(e) => {
                e.file = file.clone();
                e.writable = writable;
            }
            None => {
                d.clients.insert(
                    client.clone(),
                    ClientEntry {
                        file: file.clone(),
                        aw_ids: BTreeSet::new(),
                        writable,
                    },
                );
            }
        }
        d.idle_since = None;
        let state = d
            .doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let deliveries = d
            .awareness_snapshot(client)
            .map(|a| Delivery {
                to: client.clone(),
                file: file.clone(),
                msg: DocMsg::Awareness(a),
            })
            .into_iter()
            .collect();
        st.refs.insert((client.clone(), file.clone()), loc.clone());
        Ok(Some(DocOpened {
            state,
            writable,
            deliveries,
        }))
    }

    /// `doc.sync` / `DocSync` (`viewer`): a y-protocols sync message. Step 1 is answered with step 2.
    /// Step 2 and update messages are updates: they need `editor`, except that a viewer's message that
    /// brings nothing new is accepted (and ignored).
    pub fn sync(&self, client: &C, role: Role, file: &FileRef, message: &[u8]) -> Result<SyncReply<C>> {
        require(role, Capability::ReadFiles)?;
        if message.len() > self.shared.cfg.max_update_bytes {
            return Err(FilesError::too_large("sync message too large"));
        }
        let msg = SyncMessage::decode_v1(message)
            .map_err(|e| FilesError::bad(format!("not a y-protocols sync message: {e}")))?;
        match msg {
            SyncMessage::SyncStep1(sv) => {
                let mut st = self.shared.lock();
                let (_, d) = st.doc_of(client, file)?;
                let diff = d.doc.transact().encode_diff_v1(&sv);
                Ok(SyncReply {
                    reply: Some(SyncMessage::SyncStep2(diff).encode_v1()),
                    deliveries: Vec::new(),
                })
            }
            SyncMessage::SyncStep2(u) | SyncMessage::Update(u) => Ok(SyncReply {
                reply: None,
                deliveries: self.apply_from(client, role, file, &u)?,
            }),
        }
    }

    /// `doc.update` / `DocUpdate` (`editor`): a Yjs v1 update. Returns the update for the other
    /// clients. A malformed update is refused (`bad_request`) and leaves the document as it was; an
    /// update that depends on state the document does not have (the client holds a document from
    /// before a reload) is refused with `conflict` after its applicable part is kept: the client must
    /// open the document again with a fresh `Y.Doc`.
    pub fn update(&self, client: &C, role: Role, file: &FileRef, update: &[u8]) -> Result<Vec<Delivery<C>>> {
        require(role, Capability::EditFiles)?;
        self.apply_from(client, role, file, update)
    }

    fn apply_from(&self, client: &C, role: Role, file: &FileRef, bytes: &[u8]) -> Result<Vec<Delivery<C>>> {
        if bytes.len() > self.shared.cfg.max_update_bytes {
            return Err(FilesError::too_large("update too large"));
        }
        let u = Update::decode_v1(bytes).map_err(|e| FilesError::bad(format!("not a Yjs update: {e}")))?;
        let mut st = self.shared.lock();
        let (key, d) = st.doc_of(client, file)?;
        let opened_writable = d.clients.get(client).is_some_and(|e| e.writable);
        if !role.allows(Capability::EditFiles) || !opened_writable {
            return if is_noop(&d.doc, &u) {
                Ok(Vec::new())
            } else if !role.allows(Capability::EditFiles) {
                Err(FilesError::forbidden("the viewer role may not edit"))
            } else {
                Err(crate::guard::tool_config_refusal())
            };
        }
        match apply(&d.doc, u) {
            Ok(Ok(Applied::Ok(out))) => {
                let Some(out) = out else { return Ok(Vec::new()) };
                d.rev += 1;
                d.last_change = Instant::now();
                Ok(d.to_others(client, DocMsg::Update(out)))
            }
            Ok(Ok(Applied::Pending(out))) => {
                if let Some(out) = out {
                    d.rev += 1;
                    d.last_change = Instant::now();
                    for del in d.to_others(client, DocMsg::Update(out)) {
                        let _ = self.shared.out.try_send(del);
                    }
                }
                Err(FilesError::conflict(
                    "the update depends on changes this document does not have: open it again",
                ))
            }
            Ok(Err(e)) => Err(FilesError::bad(format!("the update does not apply: {e}"))),
            Err(()) => {
                // yrs panicked: the document's state is not trusted any more. Close it for everyone;
                // the file keeps the last saved text.
                let key = key.clone();
                let closed = st
                    .drop_doc(&key)
                    .map(|d| d.to_all(DocMsg::Closed))
                    .unwrap_or_default();
                for del in closed {
                    let _ = self.shared.out.try_send(del);
                }
                Err(FilesError::internal(
                    "the update broke the document; it was closed",
                ))
            }
        }
    }

    /// `doc.awareness` / `DocAwareness` (`viewer`): a y-protocols awareness update, relayed unchanged to
    /// the other clients. The awareness client ids in it are bound to the first client that announces
    /// them (others may not change or remove them); their states are removed when that client closes
    /// the document or goes away.
    pub fn awareness(
        &self,
        client: &C,
        role: Role,
        file: &FileRef,
        update: &[u8],
    ) -> Result<Vec<Delivery<C>>> {
        require(role, Capability::ReadFiles)?;
        if update.len() > self.shared.cfg.max_awareness_bytes {
            return Err(FilesError::too_large("awareness update too large"));
        }
        let parsed = AwarenessUpdate::decode_v1(update)
            .map_err(|e| FilesError::bad(format!("not an awareness update: {e}")))?;
        let max_ids = self.shared.cfg.max_awareness_ids_per_client;
        let mut st = self.shared.lock();
        let (_, d) = st.doc_of(client, file)?;
        let own: BTreeSet<u64> = d
            .clients
            .get(client)
            .map(|e| e.aw_ids.clone())
            .unwrap_or_default();
        let mut new_ids = own.clone();
        for id in parsed.clients.keys() {
            let id = id.get();
            if let Some(s) = d.aw.get(&id)
                && &s.owner != client
            {
                return Err(FilesError::forbidden(
                    "that awareness id belongs to another client",
                ));
            }
            new_ids.insert(id);
        }
        if new_ids.len() > max_ids {
            return Err(FilesError::too_large("too many awareness ids"));
        }
        for (id, e) in parsed.clients {
            let id = id.get();
            if &*e.json == "null" {
                d.aw.remove(&id);
                new_ids.remove(&id);
            } else {
                d.aw.insert(
                    id,
                    AwState {
                        owner: client.clone(),
                        clock: e.clock,
                        json: e.json,
                    },
                );
            }
        }
        if let Some(entry) = d.clients.get_mut(client) {
            entry.aw_ids = new_ids;
        }
        Ok(d.to_others(client, DocMsg::Awareness(update.to_vec())))
    }

    /// `doc.close` / `DocClose`: the client leaves the document. Returns the removal of its awareness
    /// states for the others. Closing a document that is not open is not an error.
    pub fn close(&self, client: &C, file: &FileRef) -> Vec<Delivery<C>> {
        let mut st = self.shared.lock();
        let Some(key) = st.refs.remove(&(client.clone(), file.clone())) else {
            return Vec::new();
        };
        // The client may have opened the same document under another name too: keep it then.
        let still = st.refs.iter().any(|((c, _), k)| c == client && *k == key);
        if still {
            return Vec::new();
        }
        match st.docs.get_mut(&key) {
            Some(d) => d.remove_client(client),
            None => Vec::new(),
        }
    }

    /// A connection or a peer went away: it leaves every document it had open.
    pub fn client_gone(&self, client: &C) -> Vec<Delivery<C>> {
        let mut st = self.shared.lock();
        st.refs.retain(|(c, _), _| c != client);
        let mut out = Vec::new();
        for d in st.docs.values_mut() {
            out.extend(d.remove_client(client));
        }
        out
    }

    /// The documents a client has open, as it named them.
    pub fn files_of(&self, client: &C) -> Vec<FileRef> {
        let st = self.shared.lock();
        let mut v: Vec<FileRef> = st
            .refs
            .keys()
            .filter(|(c, _)| c == client)
            .map(|(_, f)| f.clone())
            .collect();
        v.sort_by(|a, b| (&a.worktree, &a.path).cmp(&(&b.worktree, &b.path)));
        v
    }

    /// The files with an open document and their clients' count (for presence and tests).
    pub fn open_documents(&self) -> Vec<(String, usize)> {
        let st = self.shared.lock();
        let mut v: Vec<_> = st
            .docs
            .values()
            .map(|d| (d.loc.rel_string(), d.clients.len()))
            .collect();
        v.sort();
        v
    }

    /// The current text of an open document (as `client` named it), for tests and tools.
    pub fn text(&self, client: &C, file: &FileRef) -> Result<String> {
        let mut st = self.shared.lock();
        let (_, d) = st.doc_of(client, file)?;
        Ok(d.text_now())
    }

    /// Runs one round of the disk work now (check files, merge, save what is due, drop idle documents),
    /// as the background driver does every [`DocsConfig::tick`]. Background deliveries go to the channel.
    pub async fn maintain(&self) {
        maintain(&self.shared).await;
    }

    /// Saves every document with unsaved changes now, whatever the delay (for a daemon shutting down).
    pub async fn flush(&self) {
        {
            let mut st = self.shared.lock();
            for d in st.docs.values_mut() {
                if d.unsaved() {
                    d.save_now = true;
                }
            }
        }
        maintain(&self.shared).await;
    }
}

/// Refuses when `client` has `limit` documents open other than `loc`.
fn limit_check<C: ClientKey>(st: &State<C>, client: &C, loc: &Located, limit: Option<usize>) -> Result<()> {
    let Some(limit) = limit else { return Ok(()) };
    let open = st
        .docs
        .iter()
        .filter(|(k, d)| *k != loc && d.clients.contains_key(client))
        .count();
    if open >= limit {
        return Err(FilesError::too_large(format!(
            "at most {limit} documents open at once from one machine"
        )));
    }
    Ok(())
}

async fn drive<C: ClientKey>(weak: Weak<Shared<C>>, tick: Duration) {
    loop {
        tokio::time::sleep(tick).await;
        let Some(shared) = weak.upgrade() else { return };
        maintain(&shared).await;
    }
}

/// What the disk check found for one document.
enum Disk {
    Same,
    Gone,
    Changed(Result<(String, Fingerprint)>),
}

async fn maintain<C: ClientKey>(shared: &Arc<Shared<C>>) {
    let cfg = shared.cfg.clone();
    let mut background = Vec::new();
    // 1. Close documents whose folder is no longer a root (a worktree was removed); drop idle
    //    documents that have nothing unsaved; collect the places to check.
    let roots: Vec<std::path::PathBuf> = shared.tree.roots().all().into_iter().map(|(_, p)| p).collect();
    let checks: Vec<(Located, Fingerprint)> = {
        let mut st = shared.lock();
        let gone: Vec<Located> = st
            .docs
            .keys()
            .filter(|k| !roots.iter().any(|r| r.as_path() == k.root()))
            .cloned()
            .collect();
        for k in gone {
            // Unsaved edits are kept: the clients are told once, and saves keep trying (they succeed
            // while the folder still exists).
            if let Some(d) = st.docs.get_mut(&k)
                && d.unsaved()
            {
                report_gone(d, &mut background);
                continue;
            }
            if let Some(d) = st.drop_doc(&k) {
                background.extend(d.to_all(DocMsg::Closed));
            }
        }
        let now = Instant::now();
        let idle: Vec<Located> = st
            .docs
            .iter()
            .filter(|(_, d)| {
                d.clients.is_empty()
                    && !d.unsaved()
                    && d.idle_since
                        .is_some_and(|t| now.duration_since(t) >= cfg.idle_drop)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in idle {
            st.drop_doc(&k);
        }
        st.docs.iter().map(|(k, d)| (k.clone(), d.disk_fp)).collect()
    };
    if checks.is_empty() {
        for del in background {
            if shared.out.send(del).await.is_err() {
                break;
            }
        }
        return;
    }
    // 2. Check the files (stat; read the ones that changed).
    let results = blocking(move || {
        Ok(checks
            .into_iter()
            .map(|(loc, fp)| {
                let r = match stat_located(&loc) {
                    Ok(None) => Disk::Gone,
                    Ok(Some(st)) if unchanged(&st, &fp) => Disk::Same,
                    Ok(Some(_)) => Disk::Changed(load(&loc)),
                    Err(e) if e.code == smurg_proto::ErrorCode::NotFound => Disk::Gone,
                    Err(e) => Disk::Changed(Err(e)),
                };
                (loc, r)
            })
            .collect::<Vec<_>>())
    })
    .await
    .unwrap_or_default();

    // 3. Merge disk changes; collect the saves that are due.
    let mut saves = Vec::new();
    {
        let mut st = shared.lock();
        let now = Instant::now();
        for (loc, r) in results {
            let mut close = false;
            if let Some(d) = st.docs.get_mut(&loc) {
                match r {
                    Disk::Same => {}
                    Disk::Gone if d.unsaved() => report_gone(d, &mut background),
                    Disk::Gone => close = true,
                    Disk::Changed(Err(e)) => {
                        if d.unsaved() {
                            report_conflict(d, &mut background, &format!("the file changed on disk: {e}"));
                        } else {
                            close = true;
                        }
                    }
                    Disk::Changed(Ok((new, fp))) => {
                        d.gone = false;
                        if new == d.disk_text {
                            d.disk_fp = fp;
                        } else if !d.unsaved() {
                            if let Some(u) = merge_disk(d, &new) {
                                background.extend(d.to_all(DocMsg::Update(u)));
                                background.extend(d.to_all(DocMsg::Reloaded));
                            }
                            d.disk_text = new;
                            d.disk_fp = fp;
                        } else {
                            d.disk_text = new;
                            d.disk_fp = fp;
                            report_conflict(
                                d,
                                &mut background,
                                "the file changed on disk while it had unsaved edits; the editor's text was kept",
                            );
                        }
                    }
                }
            }
            if close && let Some(d) = st.drop_doc(&loc) {
                background.extend(d.to_all(DocMsg::Closed));
            }
        }
        for d in st.docs.values_mut() {
            let due = d.unsaved()
                && (d.save_now
                    || d.clients.is_empty()
                    || now.duration_since(d.last_change) >= cfg.save_delay);
            if due {
                d.save_now = false;
                let text = d.text_now();
                if text == d.disk_text {
                    d.saved_rev = d.rev;
                    background.extend(d.to_all(DocMsg::Saved));
                    continue;
                }
                saves.push((d.loc.clone(), d.rev, d.disk_fp, d.gone, text));
            }
        }
    }

    // 4. Write. A file that changed since the check is left for the next round (it becomes a merge or
    //    a conflict there).
    //    A file that disappeared while the document had unsaved edits is written again.
    for (loc, rev, fp, gone, text) in saves {
        let l2 = loc.clone();
        let bytes = text.clone().into_bytes();
        let r = blocking(move || {
            match stat_located(&l2)? {
                Some(st) if fingerprint(&st) != fp && !gone => return Ok(None),
                None if !gone => return Ok(None),
                _ => {}
            }
            write_located(&l2, &bytes, None).map(|(_, st)| Some(fingerprint(&st)))
        })
        .await;
        let mut st = shared.lock();
        let Some(d) = st.docs.get_mut(&loc) else { continue };
        match r {
            Ok(Some(new_fp)) => {
                d.disk_text = text;
                d.disk_fp = new_fp;
                if d.rev == rev {
                    d.saved_rev = rev;
                }
                d.conflict_reported = false;
                d.save_failed_reported = false;
                d.gone = false;
                background.extend(d.to_all(DocMsg::Saved));
            }
            Ok(None) => {}
            Err(e) => {
                if !d.save_failed_reported {
                    d.save_failed_reported = true;
                    background.extend(d.to_all(DocMsg::SaveFailed(format!("the file was not saved: {e}"))));
                }
                // Try again after the next change or the next delay, not every tick.
                d.last_change = Instant::now();
            }
        }
    }
    for del in background {
        if shared.out.send(del).await.is_err() {
            break;
        }
    }
}

/// The message sent once when the file of a document with unsaved edits disappears.
pub const GONE_MESSAGE: &str =
    "the file is gone; your text is kept: save it elsewhere or the file will be written again";

/// The file of a document with unsaved edits disappeared: keep the document, tell its clients once,
/// and let the next save write the file again.
fn report_gone<C: ClientKey>(d: &mut DocState<C>, out: &mut Vec<Delivery<C>>) {
    d.gone = true;
    if !d.conflict_reported {
        d.conflict_reported = true;
        out.extend(d.to_all(DocMsg::Conflict(GONE_MESSAGE.to_string())));
    }
}

fn report_conflict<C: ClientKey>(d: &mut DocState<C>, out: &mut Vec<Delivery<C>>, message: &str) {
    d.save_now = true;
    if !d.conflict_reported {
        d.conflict_reported = true;
        out.extend(d.to_all(DocMsg::Conflict(message.to_string())));
    }
}

/// Merges new disk text into the document as a minimal diff in one transaction; returns the update.
fn merge_disk<C: ClientKey>(d: &mut DocState<C>, new: &str) -> Option<Vec<u8>> {
    let old = d.text_now();
    let edits = textdiff::edits(&old, new);
    if edits.is_empty() {
        return None;
    }
    let mut txn = d.doc.transact_mut();
    // The document uses byte offsets (yrs' default `OffsetKind::Bytes`); the edits are byte offsets
    // on char boundaries. Applied from the end so earlier offsets stay valid.
    for e in edits.iter().rev() {
        let (Ok(at), Ok(del)) = (u32::try_from(e.at), u32::try_from(e.delete)) else {
            return None;
        };
        if del > 0 {
            d.text.remove_range(&mut txn, at, del);
        }
        if !e.insert.is_empty() {
            d.text.insert(&mut txn, at, &e.insert);
        }
    }
    Some(txn.encode_update_v1())
}

/// The Yjs update a y-protocols sync message carries (step 2 or update); `None` for step 1 or bytes
/// that are not a sync message. For a daemon that relays one machine's document to several local
/// connections.
pub fn sync_message_update(message: &[u8]) -> Option<Vec<u8>> {
    match SyncMessage::decode_v1(message).ok()? {
        SyncMessage::SyncStep1(_) => None,
        SyncMessage::SyncStep2(u) | SyncMessage::Update(u) => Some(u),
    }
}

/// One state of an awareness update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AwarenessEntry {
    /// The awareness client id.
    pub id: u64,
    /// Its clock.
    pub clock: u32,
    /// The state is `null` (the client left).
    pub removed: bool,
}

/// The states in a y-protocols awareness update (`bad_request` when it is not one).
pub fn awareness_entries(update: &[u8]) -> Result<Vec<AwarenessEntry>> {
    let parsed = AwarenessUpdate::decode_v1(update)
        .map_err(|e| FilesError::bad(format!("not an awareness update: {e}")))?;
    let mut v: Vec<AwarenessEntry> = parsed
        .clients
        .iter()
        .map(|(id, e)| AwarenessEntry {
            id: id.get(),
            clock: e.clock,
            removed: &*e.json == "null",
        })
        .collect();
    v.sort_by_key(|e| e.id);
    Ok(v)
}

/// An awareness update that removes these states (`null` with the next clock); `None` when empty.
pub fn awareness_removal(states: &[(u64, u32)]) -> Option<Vec<u8>> {
    if states.is_empty() {
        return None;
    }
    let mut u = AwarenessUpdate {
        clients: HashMap::new(),
    };
    for (id, clock) in states {
        u.clients.insert(
            ClientID::new(*id),
            AwarenessUpdateEntry {
                clock: clock.wrapping_add(1),
                json: Arc::from("null"),
            },
        );
    }
    Some(u.encode_v1())
}
