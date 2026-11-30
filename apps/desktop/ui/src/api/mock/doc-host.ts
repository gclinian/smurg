// One shared document as a machine's daemon holds it (DESIGN.md section 10), for the mock daemon and for the tests
// of the editor's DocProvider: a Yjs document whose text is the Y.Text "content", the clients that have it open,
// and the awareness states they sent. It answers the `doc.*` ops the way editor/doc-provider.ts expects (that file's
// header lists the contract; the hand-off report lists it for the Rust engine):
//  - open: the whole state as one update, `writable` from the caller's rights; then, as an event to the opener,
//    the awareness states of everyone else who has it open;
//  - sync: y-protocols sync messages, answered with readSyncMessage (a SyncStep1 gets a SyncStep2);
//  - update: applied, relayed to every other client as a `doc` `update` event (not echoed to the sender);
//  - awareness: kept and relayed to the others; a client's states are removed (and the removal relayed) on close;
//  - the file is written SAVE_DELAY_MS after the last change (the mock's `onSave`).
import * as decoding from 'lib0/decoding';
import * as encoding from 'lib0/encoding';
import * as awarenessProtocol from 'y-protocols/awareness';
import * as syncProtocol from 'y-protocols/sync';
import * as Y from 'yjs';
import { fromBase64, toBase64 } from '../base64.ts';
import type { DocEventKind } from '../generated/index.ts';
import { TransportError } from '../transport.ts';

export interface DocClient {
  /** Delivers a `doc` event's kind and bytes to this client. */
  deliver(kind: DocEventKind | (string & {}), data: Uint8Array): void;
}

export interface DocHostOptions {
  readonly text: string;
  /** Called with the text this long after the last change (the daemon writes the file). */
  readonly onSave?: (text: string) => void;
  readonly saveDelayMs?: number;
}

export class DocHost {
  readonly doc = new Y.Doc();
  readonly awareness: awarenessProtocol.Awareness;
  private readonly clients = new Map<string, DocClient>();
  /** Which awareness client ids each connection spoke for. */
  private readonly awarenessOwners = new Map<string, Set<number>>();
  private readonly options: DocHostOptions;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  /** The file was deleted: opens answer `not_found`. */
  private gone = false;

  constructor(options: DocHostOptions) {
    this.options = options;
    this.doc.getText('content').insert(0, options.text);
    this.awareness = new awarenessProtocol.Awareness(this.doc);
    // The machine itself has no cursor.
    this.awareness.setLocalState(null);
    this.doc.on('update', (update: Uint8Array, origin: unknown) => {
      for (const [key, client] of this.clients) if (key !== origin) client.deliver('update', update);
      this.scheduleSave();
    });
  }

  text(): string {
    return this.doc.getText('content').toString();
  }

  isOpen(key: string): boolean {
    return this.clients.has(key);
  }

  open(key: string, client: DocClient, writable: boolean): { state: string; writable: boolean } {
    if (this.gone) throw new TransportError('not_found', 'no such file');
    this.clients.set(key, client);
    const others = [...this.awareness.getStates().keys()];
    if (others.length > 0) {
      const update = awarenessProtocol.encodeAwarenessUpdate(this.awareness, others);
      queueMicrotask(() => this.clients.get(key)?.deliver('awareness', update));
    }
    return { state: toBase64(Y.encodeStateAsUpdate(this.doc)), writable };
  }

  sync(key: string, message: string, writable: boolean): { message?: string } {
    this.requireOpen(key);
    const bytes = fromBase64(message);
    const type = decoding.readVarUint(decoding.createDecoder(bytes));
    if (type !== syncProtocol.messageYjsSyncStep1 && !writable) throw new TransportError('forbidden', 'editing this file needs the editor role');
    const encoder = encoding.createEncoder();
    syncProtocol.readSyncMessage(decoding.createDecoder(bytes), encoder, this.doc, key);
    return encoding.length(encoder) > 0 ? { message: toBase64(encoding.toUint8Array(encoder)) } : {};
  }

  update(key: string, update: string, writable: boolean): void {
    this.requireOpen(key);
    if (!writable) throw new TransportError('forbidden', 'editing this file needs the editor role');
    Y.applyUpdate(this.doc, fromBase64(update), key);
  }

  awarenessUpdate(key: string, update: string): void {
    this.requireOpen(key);
    const bytes = fromBase64(update);
    this.applyAwareness(key, bytes);
  }

  /** Applies an awareness update from a connection and relays it to the others. */
  applyAwareness(key: string, bytes: Uint8Array): void {
    const decoder = decoding.createDecoder(bytes);
    const owned = this.awarenessOwners.get(key) ?? new Set<number>();
    const len = decoding.readVarUint(decoder);
    for (let i = 0; i < len; i++) {
      owned.add(decoding.readVarUint(decoder));
      decoding.readVarUint(decoder);
      decoding.readVarString(decoder);
    }
    this.awarenessOwners.set(key, owned);
    awarenessProtocol.applyAwarenessUpdate(this.awareness, bytes, key);
    for (const [other, client] of this.clients) if (other !== key) client.deliver('awareness', bytes);
  }

  close(key: string): void {
    this.clients.delete(key);
    const owned = [...(this.awarenessOwners.get(key) ?? [])].filter((id) => this.awareness.getStates().has(id));
    this.awarenessOwners.delete(key);
    if (owned.length === 0) return;
    awarenessProtocol.removeAwarenessStates(this.awareness, owned, key);
    const removal = awarenessProtocol.encodeAwarenessUpdate(this.awareness, owned);
    for (const client of this.clients.values()) client.deliver('awareness', removal);
  }

  /** The machine closes the document for everyone (a channel went down, a slow client was dropped): opening again works. */
  closeAll(): void {
    for (const client of this.clients.values()) client.deliver('closed', new Uint8Array());
    this.clients.clear();
    this.awarenessOwners.clear();
  }

  /** The file was deleted: the document closes and opening it again answers `not_found`. */
  deleteFile(): void {
    this.gone = true;
    this.closeAll();
  }

  /** The file changed on disk and no one has unsaved changes: the machine replaces the content (as one change). */
  reload(text: string): void {
    const content = this.doc.getText('content');
    this.doc.transact(() => {
      content.delete(0, content.length);
      content.insert(0, text);
    }, 'disk');
  }

  destroy(): void {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.awareness.destroy();
    this.doc.destroy();
  }

  private requireOpen(key: string): void {
    if (!this.clients.has(key)) throw new TransportError('bad_request', 'the document is not open');
  }

  private scheduleSave(): void {
    if (!this.options.onSave) return;
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      this.options.onSave?.(this.text());
    }, this.options.saveDelayMs ?? 1000);
  }
}
