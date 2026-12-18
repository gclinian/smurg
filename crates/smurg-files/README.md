# smurg-files

The file tree and the shared editor's documents of one machine (DESIGN.md section 10), as a library
with no knowledge of the daemon. This page is the wiring plan for `smurg-daemon`.

## What the daemon holds, per workspace

```rust
let roots = Roots::new(&workspace_folder)?           // + .with_worktree(name, folder)? per worktree
let tree  = Arc::new(FileTree::new(roots, IgnoreOptions::default()));
let (docs, mut doc_rx) = Docs::<Client>::new(tree.clone(), DocsConfig::default());
let (files_tx, mut files_rx) = tokio::sync::mpsc::channel(64);
let watcher = FileWatcher::start(&tree.roots(), files_tx, WatchOptions::default())?;
```

- `Client` is the daemon's own key, for example `enum Client { App(ConnId), Peer(MachineId) }`
  (any `Clone + Eq + Ord + Hash + Debug + Send + Sync`). A remote machine is one client.
- `Access`: the role of the caller, the secret rule and the tool configuration rule. A peer:
  `Access::peer(role of its member's grant here)`, which refuses secrets (`.env`, `.env.*`; the folders
  `.ssh`, `.aws`, `.gnupg`, `.docker`, `.kube`, `.smurg`; `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`,
  `.claude.json`, `.credentials.json`, `.config/gh`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`, `id_ecdsa*`:
  named or reached through a link; hidden in listings) and, below the `agent` role, makes tool configuration
  read-only (`.claude`, `.vscode`, `.idea`, `.husky`, `.devcontainer`, `.github`, `.cargo`, `.gitattributes`,
  `.gitmodules`, `.gitconfig`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, `.envrc`, `.npmrc`,
  `.yarnrc`, `.yarnrc.yml`, `.pnpmfile.cjs`, `.tool-versions`, `.pre-commit-config.yaml`, `lefthook.yml`,
  `.lefthook.yml`, shell startup files; documents of them open
  with `writable: false`). See the crate docs (`lib.rs`) for the exact lists. The local interface (owner auth):
  `Role::Agent` (a `Role` converts into an `Access` without either rule). A session auth may not call
  `files.*`/`doc.*` (owner ops in `local.rs`).
- The daemon still checks the grant first (`PeerReq::capability()`); every function here checks the role
  again and refuses with `forbidden`.
- When the worktree list changes: `tree.set_roots(new_roots)`, then drop `watcher` and start a new one.
  Documents of a removed worktree are closed by the next maintenance round (`DocMsg::Closed`), except one
  with unsaved edits: it stays open, its clients get `DocMsg::Conflict(GONE_MESSAGE)` once, and it is
  written while its folder still exists (then closed). The same for a file that disappears.
- On shutdown: `docs.flush().await` (writes every unsaved document now).
- Errors are `FilesError { code: ErrorCode, message }`: put them in `ErrorBody` / `PeerError` as they are.

## Ops

Local params carry `workspace` / `machine`; a `machine` other than this one is forwarded as the matching
`PeerReq` (section 11). The table is what the machine that has the files does.

| local op | `PeerReq` | call | reply |
|---|---|---|---|
| `files.list` | `FilesList { dir, recursive }` | `tree.list(role, dir, recursive).await` | `FilesListResult { entries }` / `PeerRes::Files(entries)` |
| `files.read` | `FilesRead { file }` | `tree.read(role, file).await` | `{ data, modified, binary }` / `PeerRes::FileData` |
| `files.write` | `FilesWrite { file, data, if_modified }` | `tree.write(role, file, data, if_modified).await` | `{ modified }` / `PeerRes::FileWritten` |
| `files.create` | `FilesCreate { file, dir }` | `tree.create(role, file, dir).await` | `Empty` / `PeerRes::Ok` |
| `files.rename` | `FilesRename { from, to }` | `tree.rename(role, from, to).await` | `Empty` / `PeerRes::Ok` |
| `files.delete` | `FilesDelete { file }` | `tree.delete(role, file).await` | `Empty` / `PeerRes::Ok` |
| `doc.open` | `DocOpen { file }` | `docs.open(client, role, file).await` (a peer: `open_limited(.., Some(16))`) | `DocOpenResult { state, writable }` / `PeerRes::DocOpened { state, writable }`; then send `opened.deliveries` |
| `doc.sync` | `DocSync { file, message }` | `docs.sync(&client, role, &file, &message)` | `DocSyncResult { message: reply.reply }` / `PeerRes::DocSync`; then send `reply.deliveries` |
| `doc.update` | `DocUpdate { file, update }` | `docs.update(&client, role, &file, &update)` | `Empty` / `PeerRes::Ok`; then send the returned deliveries |
| `doc.awareness` | `DocAwareness { file, update }` | `docs.awareness(&client, role, &file, &update)` | `Empty` / `PeerRes::Ok`; then send the returned deliveries |
| `doc.close` | `DocClose { file }` | `docs.close(&client, &file)` | `Empty` / `PeerRes::Ok`; then send the returned deliveries |

`sync`, `update`, `awareness` and `close` are synchronous (CPU only, short): call them directly from the
connection task. `open` and the `tree.*` calls are async (file work runs in `spawn_blocking`).

## Sending deliveries

Every `Delivery { to, file, msg }` goes to one client, with the `FileRef` that client used:

| `msg` | local interface connection (`App`) | remote peer (`Peer`) |
|---|---|---|
| `DocMsg::Update(u)` | `Event::Doc(DocEvent { kind: Update, data: u, file, workspace, machine: this })` | `PeerEvent::DocUpdate { file, update: u }` |
| `DocMsg::Awareness(a)` | `DocEvent { kind: Awareness, data: a, .. }` | `PeerEvent::DocAwareness { file, update: a }` |
| `DocMsg::Closed` | `DocEvent { kind: Closed, data: empty, .. }` | `PeerEvent::DocClosed { file }` |
| `DocMsg::Conflict(text)` | `kind: Conflict`, data: the UTF-8 text | `PeerEvent::DocConflict { file, message }` |
| `DocMsg::SaveFailed(text)` | `kind: SaveFailed`, data: the UTF-8 text | `PeerEvent::DocSaveFailed { file, message }` |
| `DocMsg::Saved` | `kind: Saved` (after a write, to every client) | `PeerEvent::DocSaved { file }` |
| `DocMsg::Reloaded` | `kind: Reloaded` (after the `Update` with the disk change) | `PeerEvent::DocReloaded { file }` |

Send the deliveries of a call after its reply. Also run one task per workspace that drains `doc_rx`
(disk merges, conflicts, closes, save failures) and sends each delivery the same way.

A peer daemon that receives `PeerEvent::DocUpdate`/`DocAwareness` for a document its own interface has open
forwards it to that interface as `Event::Doc` with `machine` set to the sending machine.

## Files events

Drain `files_rx`: each `FilesChanged { worktree, paths }` becomes
`Event::Files(FilesEvent { workspace, machine: this, worktree, paths })` to the local interface connections that
subscribed to `files`, and `PeerEvent::FilesChanged { worktree, paths }` to every connected peer whose
grant has `ReadFiles`. A path of `""` means "list again from the top". The UI lists the parent folders of
the changed paths again.

## When a connection or a peer goes away

- A local interface connection closes: `docs.client_gone(&Client::App(id))`, send the returned deliveries.
- A peer channel closes, or its member's grant drops below `viewer`: `docs.client_gone(&Client::Peer(m))`.
- A grant drops from `editor` to `viewer`: nothing to call; the next `update` is refused (the role is
  checked on every call). The client keeps `writable: true` from its open until it opens again.

## Client rules (for the UI)

- `doc.open` returns the whole state as one Yjs v1 update: start a **fresh** `Y.Doc` on every open, apply
  `state`, bind `doc.getText("content")` with y-monaco. Never merge an old `Y.Doc` into a reopened
  document: a document dropped after its idle time is loaded again with new ids (`update` refuses such a
  stale client with `conflict`: open again).
- Send local changes with `doc.update` (the `update` event of the `Y.Doc`, origin not `"server"`), cursors
  with `doc.awareness` (`encodeAwarenessUpdate`). `doc.sync` with `writeSyncStep1` re-syncs after a gap.
- A file whose line endings are mixed may be normalized by Monaco itself; the engine keeps the text exactly
  as the file has it (CRLF, a missing final newline).

A daemon that relays another machine's document to several local connections uses
`sync_message_update`, `awareness_entries` and `awareness_removal` (the other machine sees it as one client).

The daemon's side of all this is `crates/smurg-daemon/src/files.rs`.

## Tests

`cargo test -p smurg-files`. The interop fixtures in `tests/fixtures/yjs_vectors.json` come from the real
`yjs` and `y-protocols` (`tests/fixtures/gen_yjs_vectors.cjs`); `tests/fixtures/check_rust_output.cjs`
checks the other direction (see the comment at its top).
