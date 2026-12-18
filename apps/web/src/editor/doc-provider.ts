// The shared document of one open file, kept in sync with the machine that has the file over the daemon's `doc.*`
// ops (DESIGN.md section 10). Not y-websocket: the local API is request/response plus events, and every byte string
// is base64 (api/base64.ts). The document's text is the Y.Text named "content".
//
// The exchange, as this client speaks it (checked against the daemon of crates/smurg-daemon/src/files.rs and the
// end-to-end tests in apps/desktop/e2e):
//  - `doc.open` -> `{state, writable}`: `state` is the document's whole state as ONE Yjs update (v1 encoding),
//    applied as is. Its state vector (Y.encodeStateVectorFromUpdate) tells this client what the machine has.
//    `doc` events of the file may arrive BEFORE the open's answer (for a file on another machine this connection
//    joins the document before the machine answers): they are kept and applied right after the answer's state.
//  - then `doc.sync` with a y-protocols SyncStep2 carrying what this client has and the machine lacks (only when
//    writable), and a SyncStep1 (this client's state vector) to catch anything that changed since the open; the
//    answer (a SyncStep2) is applied. The daemon never answers with a SyncStep1; were it to, this client answers it
//    once more, but nothing depends on that. Messages are the bare y-protocols sync messages (varuint type +
//    varuint8array), with no y-websocket prefix.
//  - local changes: `doc.update` with a bare Yjs update (v1), in order, one request at a time, the changes of a few
//    milliseconds merged into one. Never dropped: when a request fails, the provider resyncs (open again, then
//    send the difference), which carries every change the failed request held. `unavailable` (the machine's rate
//    limit, or the machine went away) waits before that resync, with a growing delay.
//  - `doc` events arrive only on the connection that opened the document (no `subscribe` topic is needed or used):
//    `update` (a bare Yjs update from someone else or a reload from disk), `awareness` (a y-protocols awareness
//    update, the encodeAwarenessUpdate bytes with no prefix), `closed`, `conflict` (data: an optional UTF-8 text),
//    `save_failed`, `saved`, `reloaded`. A kind this build does not know is ignored.
//  - `closed` is not final: the machine also sends it when the channel to the file's machine went down or this
//    connection was too slow and was dropped from the document. The provider opens the document again as soon as
//    the machine is reachable; only a `not_found` answer to that open (the file is gone) closes it for good.
//  - `doc.awareness` sends this client's awareness update (cursor and selection, the member's name and id). The
//    machine keeps at most 8 awareness ids per client and document: before a Y.Doc is replaced by a fresh one (new
//    client id), a null state for the old id is sent, so the slot is freed at once.
//  - `doc.close` when the editor goes; this client's awareness state is removed first.
//  - after the connection to the daemon comes back, or the machine comes back online: open again and resync.
//  - an incoming update that cannot be applied because an earlier one never arrived (Yjs keeps it pending) also
//    leads to a resync: a lost update is repaired, never left as a silent divergence.
//  - refusals the screen explains: `forbidden` on open (a protected path such as `.env`: "this file is not
//    shared"), `too_large` (more than 16 documents open on that machine), `not_found` (the file is gone).
import * as decoding from 'lib0/decoding';
import * as encoding from 'lib0/encoding';
import * as awarenessProtocol from 'y-protocols/awareness';
import * as syncProtocol from 'y-protocols/sync';
import * as Y from 'yjs';
import { base64ToText, fromBase64, toBase64 } from '../api/base64.ts';
import type { DocEvent, Event, FileRef, FilesEvent, MachineId, WorkspaceId } from '../api/generated/index.ts';
import { toTransportError, type ConnectionState, type Result, type Transport, type TransportError } from '../api/transport.ts';
import { createStore, type Store } from '../state/store.ts';
import type { DocPhase } from './rights.ts';
import type { PresenceUser } from './presence.ts';

/** The daemon writes the file this long after the last change (DESIGN.md section 10). */
export const SAVE_DELAY_MS = 1000;
/** How long after the write is due "saved" is shown without a word from the daemon. */
const SAVE_MARGIN_MS = 400;
/** A `files` event this long after the last change is not this document's own save. */
export const OWN_SAVE_WINDOW_MS = SAVE_DELAY_MS + 2500;

export type SaveState = 'saved' | 'saving';

export type DocNotice =
  | { readonly kind: 'conflict'; readonly message: string | null }
  | { readonly kind: 'save_failed'; readonly message: string | null }
  /** The machine had loaded the file again (new document ids) and changes not yet sent could not be carried over. */
  | { readonly kind: 'unsent_lost' }
  | { readonly kind: 'changed_on_disk' }
  | { readonly kind: 'closed' };

export interface DocStatus {
  readonly phase: DocPhase;
  /** What `doc.open` said; null before the first answer. */
  readonly writable: boolean | null;
  readonly save: SaveState;
  /** Local changes not yet acknowledged by the daemon (queued or in flight). */
  readonly unsent: boolean;
  readonly notice: DocNotice | null;
  /** The last failure, for the screen (`unavailable`, `forbidden`, `too_large`, …). */
  readonly error: { readonly code: string; readonly message: string } | null;
  /** How many full resyncs ran after the first sync (tests, diagnostics). */
  readonly resyncs: number;
  /** Bumped when the provider had to start a fresh Y.Doc (the editor binds to the new `doc` / `text` / `awareness`). */
  readonly generation: number;
}

export interface DocProviderOptions {
  readonly transport: Pick<Transport, 'request' | 'onEvent' | 'onConnection' | 'connection'>;
  readonly workspace: WorkspaceId | null;
  /** The machine that has the file (its id, also when it is this machine). */
  readonly machine: MachineId;
  /** Leave `machine` out of requests (the daemon acts on its own machine). */
  readonly local: boolean;
  readonly file: FileRef;
  readonly user: PresenceUser;
  /** Local changes are merged for this long before one `doc.update` goes (default 8 ms). */
  readonly batchMs?: number;
  /** Tests: a clock. */
  readonly now?: () => number;
}

const ORIGIN_REMOTE = Symbol('smurg-remote');

/**
 * The daemon keeps one open document per connection and file: `doc.open` twice is one open, one `doc.close` closes
 * it. Two providers of one file on one connection (React's StrictMode mounts twice; a file closed and opened again
 * at once) share it: the count goes up when a provider first sends `doc.open` and down when it goes, and only the
 * last one sends `doc.close`. Requests keep their order on a connection, so a close sent while another provider's
 * open is on its way reaches the daemon before that open.
 */
const openCounts = new WeakMap<object, Map<string, number>>();

function countOpen(transport: object, key: string, delta: 1 | -1): number {
  let counts = openCounts.get(transport);
  if (!counts) openCounts.set(transport, (counts = new Map()));
  const next = Math.max(0, (counts.get(key) ?? 0) + delta);
  if (next === 0) counts.delete(key);
  else counts.set(key, next);
  return next;
}
const MAX_SYNC_ROUNDS = 2;

/** `doc.open` itself failed (its `not_found` means the file is gone; a later op's means the document is not open). */
class OpenFailed extends Error {
  readonly error: TransportError;
  constructor(error: TransportError) {
    super(error.message);
    this.error = error;
  }
}
const RETRY_MS = [500, 1000, 2000, 5000, 10_000];

/**
 * Whether a `files` event about this file is the daemon writing our own changes, someone else's, or a change made
 * on disk. The daemon writes SAVE_DELAY_MS after the LAST change, so its own write comes at least that long after a
 * change (and not much later); a change on disk comes at any time, its reload (a remote update) right next to it.
 */
export function classifyFileChange(now: number, lastLocalChange: number | null, lastRemoteChange: number | null): 'own_save' | 'peer_save' | 'external' {
  const saveOf = (at: number | null): boolean => at !== null && now - at >= SAVE_DELAY_MS - 200 && now - at <= OWN_SAVE_WINDOW_MS;
  if (saveOf(lastLocalChange)) return 'own_save';
  if (saveOf(lastRemoteChange)) return 'peer_save';
  return 'external';
}

/** The client ids of a state vector. */
function clientsOf(stateVector: Uint8Array): Set<number> {
  return new Set(Y.decodeStateVector(stateVector).keys());
}

/** Replaces `from` with `to` in a Y.Text as one small change (common prefix and suffix kept). */
export function applyTextDiff(text: Y.Text, from: string, to: string): void {
  let start = 0;
  while (start < from.length && start < to.length && from.charCodeAt(start) === to.charCodeAt(start)) start++;
  let end = 0;
  while (end < from.length - start && end < to.length - start && from.charCodeAt(from.length - 1 - end) === to.charCodeAt(to.length - 1 - end)) end++;
  const removed = from.length - start - end;
  const inserted = to.slice(start, to.length - end);
  (text.doc as Y.Doc).transact(() => {
    if (removed > 0) text.delete(start, removed);
    if (inserted) text.insert(start, inserted);
  });
}

/** A Yjs v1 update with no structs and no deletions. */
function isEmptyUpdate(update: Uint8Array): boolean {
  return update.length <= 2 && update.every((b) => b === 0);
}

export class DocProvider {
  /** The document, its text and the cursors. Replaced (with `status.generation` bumped) when the machine loaded the
   * file again under new ids: an old Y.Doc must never be merged into such a document. */
  doc!: Y.Doc;
  text!: Y.Text;
  awareness!: awarenessProtocol.Awareness;
  readonly status: Store<DocStatus>;
  private readonly options: DocProviderOptions;
  private readonly now: () => number;
  private readonly unlisten: (() => void)[] = [];
  private queue: Uint8Array[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private awarenessTimer: ReturnType<typeof setTimeout> | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingCheck: ReturnType<typeof setTimeout> | null = null;
  private inflight = false;
  private syncing = false;
  private syncAgain = false;
  private synced = false;
  private destroyed = false;
  private closed = false;
  /** The machine dropped this client from the document (`closed`); it is opened again when it can be. */
  private detached = false;
  /** `doc.open` is on its way: `doc` events of this file wait in `early` until its answer is applied. */
  private opening = false;
  private early: DocEvent[] = [];
  /** When the machine dropped this client from the document lately (the delay before opening again grows). */
  private recentDrops: number[] = [];
  /** This provider is counted in openCounts (from its first `doc.open` until it goes). */
  private counted = false;
  private retries = 0;
  /** The app allows editing (the role check of the screen; the daemon's `writable` is the other half). */
  private editable = true;
  private transportUp: boolean;
  private machineUp = true;
  private lastLocalChange: number | null = null;
  private lastRemoteChange: number | null = null;
  /** The text when nothing was left to send (the base for carrying unsent changes into a fresh document). */
  private settledText = '';
  /** Local changes made while sending was not allowed (a viewer): never sent. */
  droppedLocal = 0;

  constructor(options: DocProviderOptions) {
    this.options = options;
    this.now = options.now ?? Date.now;
    this.transportUp = options.transport.connection().state === 'connected';
    this.status = createStore<DocStatus>({ phase: 'opening', writable: null, save: 'saved', unsent: false, notice: null, error: null, resyncs: 0, generation: 0 });
    this.makeDoc();
    this.unlisten.push(options.transport.onEvent((event) => this.onEvent(event)));
    this.unlisten.push(options.transport.onConnection((state) => this.onConnection(state)));
    if (this.transportUp) void this.resync();
    else this.patch({ phase: 'offline' });
  }

  // ---- what the screen tells the provider ----------------------------------------------------------------

  /** The screen's role check: when false, local changes are never sent (a viewer). */
  setEditable(editable: boolean): void {
    const was = this.editable;
    this.editable = editable;
    // The role now allows editing but the machine's last answer said read-only (it was given for the old grant):
    // open again, the new answer carries the new `writable`.
    if (editable && !was && this.status.get().writable === false && this.synced && !this.closed) void this.resync();
  }

  /** The machine's presence from the roster: offline pauses, back online resyncs. */
  setMachineOnline(online: boolean): void {
    if (online === this.machineUp) return;
    this.machineUp = online;
    if (!online) this.goOffline();
    else if (this.transportUp) void this.resync();
  }

  private makeDoc(): void {
    this.doc = new Y.Doc();
    this.text = this.doc.getText('content');
    this.awareness = new awarenessProtocol.Awareness(this.doc);
    this.awareness.setLocalStateField('user', { id: this.options.user.id, name: this.options.user.name });
    this.doc.on('update', this.onDocUpdate);
    this.awareness.on('update', this.onAwarenessUpdate);
  }

  private dropDoc(): void {
    this.doc.off('update', this.onDocUpdate);
    this.awareness.off('update', this.onAwarenessUpdate);
    this.awareness.destroy();
    this.doc.destroy();
  }

  private hasUnsent(): boolean {
    return this.inflight || this.queue.length > 0;
  }

  /**
   * Applies what `doc.open` returned. When the machine's document shares no client with this one, the machine
   * loaded the file again (after an idle drop or a restart: new item ids) and merging would double the text: a
   * fresh Y.Doc takes the state, and changes this client had not sent yet are carried over as one text change
   * when the text they were made on is still what the machine has (otherwise they are reported, not forced).
   */
  private applyOpened(state: Uint8Array): void {
    const ours = clientsOf(Y.encodeStateVector(this.doc));
    const theirs = clientsOf(Y.encodeStateVectorFromUpdate(state));
    const stale = this.synced && ours.size > 0 && ![...theirs].some((id) => ours.has(id));
    if (!stale) {
      Y.applyUpdate(this.doc, state, ORIGIN_REMOTE);
      return;
    }
    const mine = this.text.toString();
    const unsent = this.hasUnsent() && mine !== this.settledText;
    const base = this.settledText;
    this.queue = [];
    this.sendLeave();
    this.dropDoc();
    this.makeDoc();
    Y.applyUpdate(this.doc, state, ORIGIN_REMOTE);
    const now = this.text.toString();
    this.settledText = now;
    this.patch({ generation: this.status.get().generation + 1 });
    if (!unsent) return;
    if (now === base && this.editable && this.status.get().writable !== false) applyTextDiff(this.text, now, mine);
    else this.patch({ notice: { kind: 'unsent_lost' } });
  }

  dismissNotice(): void {
    this.patch({ notice: null });
  }

  /** Resync now (also what every repair path calls). Safe to call at any time. */
  async resync(): Promise<void> {
    if (this.destroyed || this.closed) return;
    if (this.syncing) {
      this.syncAgain = true;
      return;
    }
    if (!this.transportUp || !this.machineUp) {
      this.goOffline();
      return;
    }
    this.syncing = true;
    this.clearRetry();
    const first = !this.synced;
    this.patch({ phase: first ? 'opening' : this.detached ? 'reopening' : 'resyncing' });
    try {
      if (!this.counted) {
        this.counted = true;
        countOpen(this.options.transport, this.openKey(), 1);
      }
      let opened: Result<'doc.open'>;
      this.opening = true;
      try {
        opened = await this.options.transport.request('doc.open', this.params());
      } catch (error) {
        this.early = [];
        throw new OpenFailed(toTransportError(error));
      } finally {
        this.opening = false;
      }
      if (this.destroyed) return;
      const state = fromBase64(opened.state);
      const writable = opened.writable;
      this.detached = false;
      this.patch({ writable });
      this.applyOpened(state);
      // What came for this file while the open was on its way (already in `state` or newer: applying is idempotent).
      for (const event of this.early.splice(0)) this.onDocEvent(event);
      if (this.closed || this.detached) return;
      if (writable && this.editable) {
        // Everything queued so far is in the difference; what changes from here on is queued again.
        this.queue = [];
        const diff = Y.encodeStateAsUpdate(this.doc, Y.encodeStateVectorFromUpdate(state));
        if (!isEmptyUpdate(diff)) await this.exchange(this.syncStep2(diff));
      }
      const step1 = encoding.createEncoder();
      syncProtocol.writeSyncStep1(step1, this.doc);
      await this.exchange(encoding.toUint8Array(step1));
      if (this.destroyed) return;
      this.synced = true;
      this.retries = 0;
      this.patch({ phase: 'synced', error: null, resyncs: this.status.get().resyncs + (first ? 0 : 1) });
      this.sendAwarenessNow();
    } catch (error) {
      if (error instanceof OpenFailed) this.syncFailed(error.error, true);
      else this.syncFailed(toTransportError(error), false);
    } finally {
      this.syncing = false;
      if (!this.destroyed) {
        if (this.syncAgain) {
          this.syncAgain = false;
          void this.resync();
        } else {
          this.updateUnsent();
          this.flush();
        }
      }
    }
  }

  /** Sends what is still queued, removes this client's cursor, closes the document. */
  destroy(): void {
    if (this.destroyed) return;
    const wasOpen = this.synced && !this.closed && !this.detached && this.transportUp && this.machineUp;
    // A last flush of queued changes; when it fails the machine still has everything acknowledged so far, and the
    // change that was typed in the last few milliseconds before closing is lost only if the daemon is unreachable.
    if (wasOpen && this.queue.length > 0 && this.canSend()) {
      const update = this.queue.length === 1 ? (this.queue[0] as Uint8Array) : Y.mergeUpdates(this.queue);
      this.queue = [];
      void this.options.transport.request('doc.update', { ...this.params(), update: toBase64(update) }).catch(() => {});
    }
    if (wasOpen) {
      // A null state with a newer clock: the others drop this cursor at once instead of after 30 s.
      this.awareness.off('update', this.onAwarenessUpdate);
      this.awareness.setLocalState(null);
      const leave = awarenessProtocol.encodeAwarenessUpdate(this.awareness, [this.doc.clientID]);
      void this.options.transport.request('doc.awareness', { ...this.params(), update: toBase64(leave) }).catch(() => {});
    }
    if (this.counted && countOpen(this.options.transport, this.openKey(), -1) === 0 && !this.closed && this.transportUp) {
      void this.options.transport.request('doc.close', this.params()).catch(() => {});
    }
    this.destroyed = true;
    for (const off of this.unlisten.splice(0)) off();
    for (const timer of [this.flushTimer, this.awarenessTimer, this.saveTimer, this.retryTimer, this.pendingCheck]) if (timer) clearTimeout(timer);
    this.dropDoc();
  }

  // ---- local changes -------------------------------------------------------------------------------------

  private readonly onDocUpdate = (update: Uint8Array, origin: unknown): void => {
    if (origin === ORIGIN_REMOTE) {
      this.lastRemoteChange = this.now();
      if (!this.hasUnsent()) this.settledText = this.text.toString();
      return;
    }
    if (!this.canSend()) {
      this.droppedLocal++;
      return;
    }
    this.queue.push(update);
    this.lastLocalChange = this.now();
    this.patch({ save: 'saving', unsent: true });
    this.scheduleSaved();
    this.scheduleFlush();
  };

  private canSend(): boolean {
    return this.editable && this.status.get().writable !== false && !this.closed && !this.detached && (this.synced || this.syncing);
  }

  private scheduleFlush(): void {
    if (this.flushTimer) return;
    this.flushTimer = setTimeout(() => {
      this.flushTimer = null;
      this.flush();
    }, this.options.batchMs ?? 8);
  }

  private flush(): void {
    if (this.destroyed || this.inflight || this.syncing || this.queue.length === 0) return;
    if (!this.transportUp || !this.machineUp || this.closed || this.detached) return;
    const batch = this.queue;
    this.queue = [];
    const update = batch.length === 1 ? (batch[0] as Uint8Array) : Y.mergeUpdates(batch);
    this.inflight = true;
    this.options.transport.request('doc.update', { ...this.params(), update: toBase64(update) }).then(
      () => {
        this.inflight = false;
        this.updateUnsent();
        this.flush();
      },
      (error: unknown) => {
        this.inflight = false;
        const e = toTransportError(error);
        if (this.destroyed) return;
        if (e.code === 'forbidden') {
          // The grant changed under us: the machine refuses edits now. The change stays local and is not sent.
          this.patch({ writable: false, error: { code: e.code, message: e.message } });
          this.queue = [];
          this.updateUnsent();
          return;
        }
        // Lost: the next sync carries it (the difference is computed from the document, not from the queue).
        this.queue = batch.concat(this.queue);
        if (e.code === 'unavailable') {
          // The machine's rate limit (or it went away): wait, then resync.
          this.patch({ error: { code: e.code, message: e.message } });
          this.retryLater();
        } else void this.resync();
      },
    );
  }

  private updateUnsent(): void {
    const unsent = this.hasUnsent();
    if (!unsent) this.settledText = this.text.toString();
    this.patch({ unsent });
  }

  private scheduleSaved(): void {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      if (this.destroyed) return;
      if (this.status.get().unsent) this.scheduleSaved();
      else this.patch({ save: 'saved' });
    }, SAVE_DELAY_MS + SAVE_MARGIN_MS);
  }

  // ---- awareness ------------------------------------------------------------------------------------------

  private readonly onAwarenessUpdate = ({ added, updated, removed }: { added: number[]; updated: number[]; removed: number[] }, origin: unknown): void => {
    if (origin === ORIGIN_REMOTE) return;
    const self = this.doc.clientID;
    if (![...added, ...updated, ...removed].includes(self)) return;
    if (this.awarenessTimer) return;
    // Cursor moves come in bursts: one message per 30 ms is plenty.
    this.awarenessTimer = setTimeout(() => {
      this.awarenessTimer = null;
      this.sendAwarenessNow();
    }, 30);
  };

  private sendAwarenessNow(): void {
    if (this.destroyed || !this.synced || this.closed || this.detached || !this.transportUp || !this.machineUp) return;
    const update = awarenessProtocol.encodeAwarenessUpdate(this.awareness, [this.doc.clientID]);
    this.options.transport.request('doc.awareness', { ...this.params(), update: toBase64(update) }).catch(() => {
      // Cursors are best effort: the next move or the 15 s renewal sends them again.
    });
  }

  /** A null state for this Y.Doc's client id, before the doc is dropped: the machine frees its awareness slot. */
  private sendLeave(): void {
    if (this.destroyed || this.closed || !this.transportUp || !this.machineUp) return;
    this.awareness.off('update', this.onAwarenessUpdate);
    this.awareness.setLocalState(null);
    const leave = awarenessProtocol.encodeAwarenessUpdate(this.awareness, [this.doc.clientID]);
    this.options.transport.request('doc.awareness', { ...this.params(), update: toBase64(leave) }).catch(() => {});
  }

  // ---- incoming ---------------------------------------------------------------------------------------------

  private matches(data: { workspace?: WorkspaceId; machine?: MachineId; file?: FileRef; worktree?: string | null }): boolean {
    if (this.options.workspace && data.workspace && data.workspace !== this.options.workspace) return false;
    return data.machine === this.options.machine;
  }

  private onEvent(event: Event): void {
    if (this.destroyed) return;
    if (event.event === 'doc') {
      const data = event.data;
      if (!this.matches(data) || (data.file.worktree ?? null) !== (this.options.file.worktree ?? null) || data.file.path !== this.options.file.path) return;
      if (this.opening) this.early.push(data);
      else this.onDocEvent(data);
    } else if (event.event === 'files') {
      const data = event.data;
      if (!this.matches(data) || (data.worktree ?? null) !== (this.options.file.worktree ?? null) || !data.paths.includes(this.options.file.path)) return;
      this.onFileChanged(data);
    }
  }

  private onDocEvent(data: DocEvent): void {
    const kind = data.kind as string;
    switch (kind) {
      case 'update': {
        if (this.closed || this.detached) return;
        Y.applyUpdate(this.doc, fromBase64(data.data), ORIGIN_REMOTE);
        this.checkPending();
        return;
      }
      case 'awareness':
        awarenessProtocol.applyAwarenessUpdate(this.awareness, fromBase64(data.data), ORIGIN_REMOTE);
        return;
      case 'closed':
        this.dropped();
        return;
      case 'conflict': {
        let message: string | null = null;
        try {
          message = data.data ? base64ToText(data.data) || null : null;
        } catch {
          message = null;
        }
        this.patch({ notice: { kind: 'conflict', message } });
        return;
      }
      case 'save_failed': {
        let message: string | null = null;
        try {
          message = data.data ? base64ToText(data.data) || null : null;
        } catch {
          message = null;
        }
        this.patch({ notice: { kind: 'save_failed', message } });
        return;
      }
      case 'saved':
        if (!this.status.get().unsent) this.patch({ save: 'saved' });
        return;
      case 'reloaded':
        this.patch({ notice: { kind: 'changed_on_disk' } });
        return;
      default:
        return;
    }
  }

  private onFileChanged(_data: FilesEvent): void {
    if (this.closed) return;
    if (this.detached) {
      // Dropped from the document and the file changed: open again now (a `not_found` says it is gone).
      this.clearRetry();
      void this.resync();
      return;
    }
    const now = this.now();
    const kind = classifyFileChange(now, this.lastLocalChange, this.lastRemoteChange);
    if (kind === 'own_save') {
      // The daemon wrote the file: when nothing is left to send and the last change is at least the save delay old,
      // this write has everything.
      const s = this.status.get();
      if (!s.unsent) this.patch({ save: 'saved' });
      return;
    }
    if (kind === 'external') this.patch({ notice: this.status.get().unsent ? { kind: 'conflict', message: null } : { kind: 'changed_on_disk' } });
  }

  /** An update that waits for one that never came: resync (debounced: an open in progress fills the gap itself). */
  private checkPending(): void {
    if (this.pendingCheck) return;
    this.pendingCheck = setTimeout(() => {
      this.pendingCheck = null;
      if (this.destroyed || this.syncing) return;
      const store = this.doc.store as unknown as { pendingStructs: unknown; pendingDs: unknown };
      if (store.pendingStructs !== null || store.pendingDs !== null) void this.resync();
    }, 60);
  }

  private onConnection(state: ConnectionState): void {
    const up = state.state === 'connected';
    if (up === this.transportUp) return;
    this.transportUp = up;
    if (!up) this.goOffline();
    else if (this.machineUp) void this.resync();
  }

  /**
   * The machine dropped this client from the document (`closed`): the file was deleted, the channel to its machine
   * went down, or this connection was too slow. Not final: the document is opened again when the machine is
   * reachable (a `not_found` then means the file is gone). Changes not yet sent stay and go with that resync.
   */
  private dropped(): void {
    if (this.closed || this.destroyed) return;
    this.detached = true;
    this.patch({ phase: 'reopening' });
    const others = [...this.awareness.getStates().keys()].filter((id) => id !== this.doc.clientID);
    if (others.length > 0) awarenessProtocol.removeAwarenessStates(this.awareness, others, ORIGIN_REMOTE);
    const now = this.now();
    this.recentDrops = [...this.recentDrops.filter((at) => now - at < 30_000), now];
    if (!this.transportUp || !this.machineUp) return; // reopened when it is back (onConnection, setMachineOnline)
    const delay = this.recentDrops.length <= 1 ? 0 : (RETRY_MS[Math.min(this.recentDrops.length - 2, RETRY_MS.length - 1)] as number);
    this.clearRetry();
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      void this.resync();
    }, delay);
  }

  private goOffline(): void {
    if (this.closed || this.destroyed) return;
    this.patch({ phase: 'offline' });
    // Others' cursors are stale while away; theirs come back with the resync's awareness.
    const others = [...this.awareness.getStates().keys()].filter((id) => id !== this.doc.clientID);
    if (others.length > 0) awarenessProtocol.removeAwarenessStates(this.awareness, others, ORIGIN_REMOTE);
  }

  private syncFailed(error: TransportError, onOpen: boolean): void {
    if (this.destroyed) return;
    const failure = { code: error.code, message: error.message };
    if (error.code === 'unavailable' || error.code === 'daemon_not_running' || error.code === 'timeout') {
      // The machine is not reachable, or its rate limit said "slow down": the same wait, then again.
      this.patch({ phase: this.detached ? 'reopening' : 'offline', error: failure });
    } else if (error.code === 'not_found' && onOpen) {
      // The file is gone (deleted or moved): final.
      this.closed = true;
      this.detached = false;
      this.queue = [];
      this.patch({ phase: 'closed', notice: { kind: 'closed' }, error: failure, unsent: false });
      awarenessProtocol.removeAwarenessStates(this.awareness, [...this.awareness.getStates().keys()].filter((id) => id !== this.doc.clientID), ORIGIN_REMOTE);
      return;
    } else if (error.code === 'not_found') {
      // "The document is not open": the machine dropped it between the open and the sync. Open again.
      this.detached = true;
      this.patch({ phase: 'reopening', error: failure });
    } else if (error.code === 'forbidden' || error.code === 'too_large' || error.code === 'bad_request') {
      // A protected path ("this file is not shared"), too many open documents on that machine: the screen says so
      // and offers to try again.
      this.patch({ phase: 'failed', error: failure });
      return;
    } else {
      this.patch({ phase: 'failed', error: failure });
    }
    this.retryLater();
  }

  /** Resync after a growing delay; a reconnect or the machine coming back also resyncs at once. */
  private retryLater(): void {
    if (this.destroyed || this.closed) return;
    const delay = RETRY_MS[Math.min(this.retries, RETRY_MS.length - 1)] as number;
    this.retries++;
    this.clearRetry();
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      void this.resync();
    }, delay);
  }

  private clearRetry(): void {
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
  }

  // ---- the wire ---------------------------------------------------------------------------------------------

  private params(): { workspace?: WorkspaceId; machine?: MachineId; file: FileRef } {
    const { workspace, machine, local, file } = this.options;
    return { ...(workspace ? { workspace } : {}), ...(local ? {} : { machine }), file: { ...file } };
  }

  private openKey(): string {
    const { machine, file } = this.options;
    return `${machine}|${file.worktree ?? ''}|${file.path}`;
  }

  private syncStep2(update: Uint8Array): Uint8Array {
    const encoder = encoding.createEncoder();
    encoding.writeVarUint(encoder, syncProtocol.messageYjsSyncStep2);
    encoding.writeVarUint8Array(encoder, update);
    return encoding.toUint8Array(encoder);
  }

  /** One `doc.sync` and its answer applied (a SyncStep1 answer, which the daemon never sends, is answered once). */
  private async exchange(first: Uint8Array): Promise<void> {
    let message: Uint8Array | null = first;
    for (let round = 0; message && round < MAX_SYNC_ROUNDS; round++) {
      const result = await this.options.transport.request('doc.sync', { ...this.params(), message: toBase64(message) });
      if (this.destroyed || !result.message) return;
      const decoder = decoding.createDecoder(fromBase64(result.message));
      const encoder = encoding.createEncoder();
      const type = syncProtocol.readSyncMessage(decoder, encoder, this.doc, ORIGIN_REMOTE);
      // A SyncStep1 from the machine asks for what it lacks; a viewer has nothing to give.
      message = type === syncProtocol.messageYjsSyncStep1 && encoding.length(encoder) > 0 && this.status.get().writable && this.editable ? encoding.toUint8Array(encoder) : null;
    }
  }

  private patch(change: Partial<DocStatus>): void {
    if (this.destroyed) return;
    this.status.set((s) => {
      for (const key of Object.keys(change) as (keyof DocStatus)[]) if (!Object.is(s[key], change[key])) return { ...s, ...change };
      return s;
    });
  }
}
