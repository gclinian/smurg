// @vitest-environment node
// The DocProvider against a fake daemon (api/mock/doc-host.ts behind an in-test transport): convergence of two
// editors, a lost update repaired by a resync, the resync after a reconnect, a viewer's edits never sent,
// cursors coming and going, and the exact base64 framing of every message.
import * as decoding from 'lib0/decoding';
import * as syncProtocol from 'y-protocols/sync';
import * as Y from 'yjs';
import { afterEach, describe, expect, it } from 'vitest';
import { fromBase64, toBase64 } from '../api/base64.ts';
import type { DocEventKind, Event, OpName } from '../api/generated/index.ts';
import { DocHost } from '../api/mock/doc-host.ts';
import { TransportError, type ConnectionState, type Params, type Result } from '../api/transport.ts';
import { classifyFileChange, DocProvider, OWN_SAVE_WINDOW_MS } from './doc-provider.ts';
import { remoteCursors } from './presence.ts';

const WS = 'ws_AAAAAAAAAAAAAAAAAAAAAA';
const MACHINE = 'a1b2c3d4e5f60718293a4b5c6d7e8f90';
const FILE = { worktree: null, path: 'src/a.ts' };

const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;

/** One app connection to the fake daemon. */
class FakeTransport {
  readonly sent: { op: OpName; params: Record<string, unknown> }[] = [];
  private readonly events = new Set<(event: Event) => void>();
  private readonly conns = new Set<(state: ConnectionState) => void>();
  private state: ConnectionState = { state: 'connected' };
  /** Refuse the next N `doc.update` requests (the update is lost in transit). */
  failUpdates = 0;
  /** Do not deliver the next N `update` events to this client. */
  loseEvents = 0;
  /** Swapped by a test: the daemon restarted and loaded the file again (new ids). */
  host: DocHost;
  readonly key: string;
  readonly writable: boolean;

  constructor(host: DocHost, key: string, writable = true) {
    this.host = host;
    this.key = key;
    this.writable = writable;
  }

  connection(): ConnectionState {
    return this.state;
  }

  onEvent(listener: (event: Event) => void): () => void {
    this.events.add(listener);
    return () => this.events.delete(listener);
  }

  onConnection(listener: (state: ConnectionState) => void): () => void {
    this.conns.add(listener);
    return () => this.conns.delete(listener);
  }

  setConnected(up: boolean): void {
    this.state = up ? { state: 'connected' } : { state: 'disconnected' };
    if (!up) this.host.close(this.key); // the daemon forgets a connection that went away
    for (const l of [...this.conns]) l(this.state);
  }

  deliver(kind: DocEventKind | string, data: Uint8Array): void {
    if (this.state.state !== 'connected') return;
    if (kind === 'update' && this.loseEvents > 0) {
      this.loseEvents--;
      return;
    }
    const event = { event: 'doc', data: { workspace: WS, machine: MACHINE, file: { ...FILE }, kind, data: toBase64(data) } } as Event;
    queueMicrotask(() => {
      for (const l of [...this.events]) l(event);
    });
  }

  emit(event: Event): void {
    for (const l of [...this.events]) l(event);
  }

  request<O extends OpName>(op: O, params: Params<O>): Promise<Result<O>> {
    const p = params as unknown as Record<string, unknown>;
    this.sent.push({ op, params: structuredClone(p) });
    return new Promise((resolve, reject) => {
      queueMicrotask(() => {
        try {
          if (this.state.state !== 'connected') throw new TransportError('unavailable', 'not connected');
          resolve(this.handle(op, p) as Result<O>);
        } catch (error) {
          reject(error);
        }
      });
    });
  }

  private handle(op: OpName, p: Record<string, unknown>): unknown {
    switch (op) {
      case 'doc.open':
        return this.host.open(this.key, this, this.writable);
      case 'doc.sync':
        return this.host.sync(this.key, String(p['message']), this.writable);
      case 'doc.update':
        if (this.failUpdates > 0) {
          this.failUpdates--;
          throw new TransportError('internal', 'lost on purpose');
        }
        this.host.update(this.key, String(p['update']), this.writable);
        return {};
      case 'doc.awareness':
        this.host.awarenessUpdate(this.key, String(p['update']));
        return {};
      case 'doc.close':
        this.host.close(this.key);
        return {};
      default:
        throw new TransportError('unknown_op', op);
    }
  }
}

const providers: DocProvider[] = [];
const hosts: DocHost[] = [];

function setup(text = 'hello\n'): DocHost {
  const host = new DocHost({ text });
  hosts.push(host);
  return host;
}

function connect(host: DocHost, key: string, options: { writable?: boolean; name?: string } = {}): { t: FakeTransport; p: DocProvider } {
  const t = new FakeTransport(host, key, options.writable ?? true);
  const p = new DocProvider({ transport: t, workspace: WS, machine: MACHINE, local: true, file: FILE, user: { id: `u_${key}`, name: options.name ?? key }, batchMs: 2 });
  providers.push(p);
  return { t, p };
}

async function settle(ms = 40): Promise<void> {
  for (let i = 0; i < 4; i++) await new Promise((r) => setTimeout(r, ms / 4));
}

async function until(check: () => boolean, ms = 2000): Promise<void> {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error('timed out');
    await new Promise((r) => setTimeout(r, 5));
  }
}

afterEach(() => {
  for (const p of providers.splice(0)) p.destroy();
  for (const h of hosts.splice(0)) h.destroy();
});

describe('DocProvider', () => {
  it('opens with the file content and two editors converge', async () => {
    const host = setup('hello\n');
    const a = connect(host, 'a');
    const b = connect(host, 'b');
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    expect(a.p.text.toString()).toBe('hello\n');
    expect(a.p.status.get().writable).toBe(true);

    a.p.text.insert(0, 'A');
    b.p.text.insert(b.p.text.length, 'B');
    a.p.text.insert(3, 'x');
    b.p.text.delete(0, 1);
    await settle(80);
    expect(a.p.text.toString()).toBe(b.p.text.toString());
    expect(host.text()).toBe(a.p.text.toString());
    // In order, merged: fewer requests than changes, never more.
    expect(a.t.sent.filter((s) => s.op === 'doc.update').length).toBeLessThanOrEqual(2);
  });

  it('sends the changes typed in one burst as one doc.update', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    for (const ch of 'typing') a.p.text.insert(a.p.text.length, ch);
    await settle();
    expect(a.t.sent.filter((s) => s.op === 'doc.update')).toHaveLength(1);
    expect(host.text()).toBe('typing');
  });

  it('resyncs after a doc.update fails, and nothing is lost', async () => {
    const host = setup('base');
    const a = connect(host, 'a');
    const b = connect(host, 'b');
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    a.t.failUpdates = 1;
    a.p.text.insert(4, '-lost-then-found');
    await until(() => a.p.status.get().resyncs === 1);
    await settle();
    expect(host.text()).toBe('base-lost-then-found');
    expect(b.p.text.toString()).toBe('base-lost-then-found');
    expect(a.p.status.get().phase).toBe('synced');
    expect(a.p.status.get().unsent).toBe(false);
  });

  it('repairs an update event that never arrived instead of diverging', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    const b = connect(host, 'b');
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    b.t.loseEvents = 1;
    a.p.text.insert(0, 'one');
    await settle();
    expect(b.p.text.toString()).toBe(''); // lost on the way
    a.p.text.insert(3, ' two'); // depends on the lost one: Yjs keeps it pending, the provider resyncs
    await until(() => b.p.status.get().resyncs === 1);
    await settle();
    expect(b.p.text.toString()).toBe('one two');
    expect(a.p.text.toString()).toBe('one two');
  });

  it('resyncs after the connection comes back: offline edits of others arrive, own queued ones go', async () => {
    const host = setup('x');
    const a = connect(host, 'a');
    const b = connect(host, 'b');
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    a.t.setConnected(false);
    expect(a.p.status.get().phase).toBe('offline');
    b.p.text.insert(1, 'B');
    a.p.text.insert(0, 'A'); // queued while away (the screen is read-only then, but nothing typed is ever dropped)
    await settle();
    expect(host.text()).toBe('xB');
    a.t.setConnected(true);
    await until(() => a.p.status.get().phase === 'synced' && a.p.status.get().resyncs === 1);
    await settle();
    expect(a.p.text.toString()).toBe('AxB');
    expect(host.text()).toBe('AxB');
    expect(b.p.text.toString()).toBe('AxB');
    expect(a.t.sent.filter((s) => s.op === 'doc.open')).toHaveLength(2);
  });

  it('starts a fresh document when the machine loaded the file again, instead of doubling the text', async () => {
    const host = setup('hello');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.p.text.insert(5, '!');
    await settle();
    expect(host.text()).toBe('hello!');
    const oldDoc = a.p.doc;
    a.t.setConnected(false);
    const reloaded = setup(host.text()); // the daemon restarted: same text, new ids
    a.t.host = reloaded;
    a.t.setConnected(true);
    await until(() => a.p.status.get().phase === 'synced' && a.p.status.get().resyncs === 1);
    expect(a.p.status.get().generation).toBe(1);
    expect(a.p.doc).not.toBe(oldDoc);
    expect(a.p.text.toString()).toBe('hello!');
    expect(reloaded.text()).toBe('hello!');
    a.p.text.insert(0, '>');
    await settle();
    expect(reloaded.text()).toBe('>hello!');
  });

  it('carries changes not yet sent into the fresh document when the file is still as they found it', async () => {
    const host = setup('abc');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.t.setConnected(false);
    a.p.text.insert(3, 'd'); // typed while away: queued
    a.t.host = setup('abc');
    a.t.setConnected(true);
    await until(() => a.p.status.get().phase === 'synced' && a.p.status.get().generation === 1);
    await settle();
    expect(a.p.text.toString()).toBe('abcd');
    expect(a.t.host.text()).toBe('abcd');
    expect(a.p.status.get().notice).toBeNull();
  });

  it('reports changes it cannot carry over when the file changed meanwhile', async () => {
    const host = setup('abc');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.t.setConnected(false);
    a.p.text.insert(3, 'd');
    a.t.host = setup('xyz');
    a.t.setConnected(true);
    await until(() => a.p.status.get().phase === 'synced' && a.p.status.get().generation === 1);
    await settle();
    expect(a.p.text.toString()).toBe('xyz');
    expect(a.t.host.text()).toBe('xyz');
    expect(a.p.status.get().notice).toEqual({ kind: 'unsent_lost' });
  });

  it('never sends the edits of a viewer', async () => {
    const host = setup('read me');
    const v = connect(host, 'v', { writable: false });
    await until(() => v.p.status.get().phase === 'synced');
    expect(v.p.status.get().writable).toBe(false);
    v.p.text.insert(0, 'X');
    await settle();
    expect(v.t.sent.map((s) => s.op)).not.toContain('doc.update');
    expect(host.text()).toBe('read me');
    expect(v.p.droppedLocal).toBe(1);
    // A resync of a viewer does not push its local state either.
    await v.p.resync();
    const syncs = v.t.sent.filter((s) => s.op === 'doc.sync').map((s) => fromBase64(String(s.params['message']))[0]);
    expect(syncs.every((type) => type === syncProtocol.messageYjsSyncStep1)).toBe(true);
    expect(host.text()).toBe('read me');
  });

  it('opens again when the role starts allowing edits, so the new grant takes effect', async () => {
    const host = setup('abc');
    const t = new FakeTransport(host, 'g', false);
    const p = new DocProvider({ transport: t, workspace: WS, machine: MACHINE, local: false, file: FILE, user: { id: 'u', name: 'u' }, batchMs: 2 });
    providers.push(p);
    p.setEditable(false);
    await until(() => p.status.get().phase === 'synced');
    expect(p.status.get().writable).toBe(false);
    (t as { writable: boolean }).writable = true; // the owner gave the editor role
    p.setEditable(true);
    await until(() => p.status.get().writable === true);
    p.text.insert(3, 'd');
    await until(() => host.text() === 'abcd');
  });

  it('does not send when the screen says no, even if the machine would allow it', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    a.p.setEditable(false);
    await until(() => a.p.status.get().phase === 'synced');
    a.p.text.insert(0, 'nope');
    await settle();
    expect(a.t.sent.map((s) => s.op)).not.toContain('doc.update');
    expect(host.text()).toBe('');
  });

  it('shows others’ cursors with their names, and drops them when they leave', async () => {
    const host = setup('abc');
    const a = connect(host, 'a', { name: 'Ian' });
    const b = connect(host, 'b', { name: 'Mei' });
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    b.p.awareness.setLocalStateField('selection', { anchor: Y.createRelativePositionFromTypeIndex(b.p.text, 1), head: Y.createRelativePositionFromTypeIndex(b.p.text, 2) });
    await until(() => remoteCursors(a.p.awareness.getStates(), a.p.doc.clientID).length === 1);
    const [mei] = remoteCursors(a.p.awareness.getStates(), a.p.doc.clientID);
    expect(mei?.name).toBe('Mei');
    expect(mei?.color).toMatch(/^#[0-9a-f]{6}$/);
    // A late joiner gets the cursors already there.
    const c = connect(host, 'c', { name: 'Ravi' });
    await until(() => remoteCursors(c.p.awareness.getStates(), c.p.doc.clientID).some((x) => x.name === 'Mei'));
    // Mei closes the file: her cursor goes at once.
    b.p.destroy();
    await until(() => !remoteCursors(a.p.awareness.getStates(), a.p.doc.clientID).some((x) => x.name === 'Mei'));
    expect(remoteCursors(a.p.awareness.getStates(), a.p.doc.clientID).map((x) => x.name)).toEqual(['Ravi']);
  });

  it('frames every message exactly: padded base64, bare sync messages and Yjs updates', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.p.text.insert(0, 'é漢字🙂');
    await settle();
    a.p.awareness.setLocalStateField('selection', null);
    await settle();
    for (const { op, params } of a.t.sent) {
      for (const field of ['message', 'update'] as const) {
        const value = params[field];
        if (value === undefined) continue;
        expect([op, BASE64.test(String(value))]).toEqual([op, true]);
        expect(toBase64(fromBase64(String(value)))).toBe(value);
      }
      expect(params['file']).toEqual(FILE);
      expect(params['workspace']).toBe(WS);
      expect('machine' in params).toBe(false); // this machine: left out
    }
    const update = a.t.sent.find((s) => s.op === 'doc.update');
    const check = new Y.Doc();
    Y.applyUpdate(check, fromBase64(String(update?.params['update'])));
    expect(check.getText('content').toString()).toBe('é漢字🙂');
    const step1 = a.t.sent.find((s) => s.op === 'doc.sync');
    const decoder = decoding.createDecoder(fromBase64(String(step1?.params['message'])));
    expect(decoding.readVarUint(decoder)).toBe(syncProtocol.messageYjsSyncStep1);
    const aw = a.t.sent.find((s) => s.op === 'doc.awareness');
    const d = decoding.createDecoder(fromBase64(String(aw?.params['update'])));
    expect(decoding.readVarUint(d)).toBe(1); // one client
    expect(decoding.readVarUint(d)).toBe(a.p.doc.clientID);
    decoding.readVarUint(d);
    expect(JSON.parse(decoding.readVarString(d))).toMatchObject({ user: { name: 'a', id: 'u_a' } });
  });

  it('shares one open between two providers of a file on one connection (StrictMode mounts twice)', async () => {
    const host = setup('shared');
    const t = new FakeTransport(host, 'app');
    const make = () => new DocProvider({ transport: t, workspace: WS, machine: MACHINE, local: true, file: FILE, user: { id: 'u', name: 'u' }, batchMs: 2 });
    const first = make();
    first.destroy(); // before its open was answered
    const second = make();
    providers.push(second);
    await until(() => second.status.get().phase === 'synced');
    expect(t.sent.map((s) => s.op).slice(0, 3)).toEqual(['doc.open', 'doc.close', 'doc.open']);
    second.text.insert(0, '+');
    await settle();
    expect(host.text()).toBe('+shared');
    // Two at once: only the last one to go closes.
    const third = make();
    await until(() => third.status.get().phase === 'synced');
    third.destroy();
    expect(t.sent.filter((s) => s.op === 'doc.close')).toHaveLength(1);
    second.destroy();
    expect(t.sent.filter((s) => s.op === 'doc.close')).toHaveLength(2);
    await settle();
    expect(host.isOpen('app')).toBe(false);
  });

  it('names the machine in requests for a file on another machine', async () => {
    const host = setup('');
    const t = new FakeTransport(host, 'r');
    const p = new DocProvider({ transport: t, workspace: null, machine: MACHINE, local: false, file: FILE, user: { id: 'u', name: 'u' } });
    providers.push(p);
    await until(() => p.status.get().phase === 'synced');
    expect(t.sent[0]).toEqual({ op: 'doc.open', params: { machine: MACHINE, file: FILE } });
  });

  it('goes offline when the machine does, and resyncs when it is back', async () => {
    const host = setup('m');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.p.setMachineOnline(false);
    expect(a.p.status.get().phase).toBe('offline');
    a.p.setMachineOnline(true);
    await until(() => a.p.status.get().phase === 'synced' && a.p.status.get().resyncs === 1);
  });

  it('opens again after the machine dropped it (closed is not final), and keeps typing going', async () => {
    const host = setup('kept');
    const a = connect(host, 'a');
    const b = connect(host, 'b');
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    const phases: string[] = [];
    a.p.status.subscribe(() => phases.push(a.p.status.get().phase));
    host.closeAll(); // the channel went down, or the connection was too slow
    await until(() => phases.includes('reopening'));
    await until(() => a.p.status.get().phase === 'synced' && b.p.status.get().phase === 'synced');
    expect(a.p.status.get().notice).toBeNull();
    expect(a.t.sent.filter((s) => s.op === 'doc.open')).toHaveLength(2);
    a.p.text.insert(4, '!');
    await until(() => b.p.text.toString() === 'kept!');
    expect(host.text()).toBe('kept!');
  });

  it('waits for the machine before opening again after a drop', async () => {
    const host = setup('x');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.p.setMachineOnline(false);
    host.closeAll();
    await settle();
    expect(a.t.sent.filter((s) => s.op === 'doc.open')).toHaveLength(1);
    a.p.setMachineOnline(true);
    await until(() => a.p.status.get().phase === 'synced' && a.t.sent.filter((s) => s.op === 'doc.open').length === 2);
  });

  it('closes for good only when the file is gone (not_found on the reopen), and says so', async () => {
    const host = setup('gone');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    host.deleteFile();
    await until(() => a.p.status.get().phase === 'closed');
    expect(a.p.status.get().notice).toEqual({ kind: 'closed' });
    expect(a.p.status.get().error?.code).toBe('not_found');
    await settle(100);
    expect(a.t.sent.filter((s) => s.op === 'doc.open')).toHaveLength(2); // no retry loop
  });

  it('applies doc events that arrive before the doc.open answer, after the answer', async () => {
    const host = setup('ab');
    const t = new FakeTransport(host, 'early');
    // The open's answer is held back while an update for the file arrives on the connection.
    const writer = new Y.Doc();
    Y.applyUpdate(writer, Y.encodeStateAsUpdate(host.doc));
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => (release = r));
    const plain = t.request.bind(t);
    t.request = (async (op: OpName, params: never) => {
      if (op === 'doc.open') {
        const answer = await plain(op, params);
        await gate;
        return answer;
      }
      return plain(op, params);
    }) as typeof t.request;
    const p = new DocProvider({ transport: t, workspace: WS, machine: MACHINE, local: true, file: FILE, user: { id: 'u', name: 'u' }, batchMs: 2 });
    providers.push(p);
    await until(() => t.sent.some((s) => s.op === 'doc.open'));
    // Someone types after the machine made the open's state: the update comes before the answer.
    const before = Y.encodeStateVector(writer);
    writer.getText('content').insert(2, 'c');
    const update = Y.encodeStateAsUpdate(writer, before);
    t.emit({ event: 'doc', data: { workspace: WS, machine: MACHINE, file: { ...FILE }, kind: 'update', data: toBase64(update) } } as Event);
    expect(p.text.toString()).toBe(''); // kept, not applied to an empty document
    release();
    await until(() => p.status.get().phase === 'synced');
    expect(p.text.toString()).toBe('abc');
    expect(p.status.get().resyncs).toBe(0);
  });

  it('sends a null awareness state for the old client id before it starts a fresh document', async () => {
    const host = setup('hello');
    const a = connect(host, 'a', { name: 'Ian' });
    await until(() => a.p.status.get().phase === 'synced');
    await settle();
    const oldId = a.p.doc.clientID;
    a.t.setConnected(false);
    a.t.host = setup('hello'); // the daemon loaded the file again: new ids
    a.t.setConnected(true);
    await until(() => a.p.status.get().generation === 1 && a.p.status.get().phase === 'synced');
    await settle();
    const states = a.t.sent
      .filter((s) => s.op === 'doc.awareness')
      .map((s) => {
        const d = decoding.createDecoder(fromBase64(String(s.params['update'])));
        decoding.readVarUint(d);
        const id = decoding.readVarUint(d);
        decoding.readVarUint(d);
        return { id, state: JSON.parse(decoding.readVarString(d)) as unknown };
      });
    const leave = states.findIndex((x) => x.id === oldId && x.state === null);
    const fresh = states.findIndex((x) => x.id === a.p.doc.clientID && x.state !== null);
    expect(leave).toBeGreaterThanOrEqual(0);
    expect(fresh).toBeGreaterThan(leave);
    expect(a.p.doc.clientID).not.toBe(oldId);
  });

  it('backs off on unavailable (the rate limit) and resyncs, nothing lost', async () => {
    const host = setup('r');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    const plain = a.t.request.bind(a.t);
    let refused = 0;
    a.t.request = ((op: OpName, params: never) => {
      if (op === 'doc.update' && refused === 0) {
        refused++;
        a.t.sent.push({ op, params: {} });
        return Promise.reject(new TransportError('unavailable', 'too many document messages from your machine: slow down'));
      }
      return plain(op, params);
    }) as typeof a.t.request;
    a.p.text.insert(1, 's');
    await until(() => a.p.status.get().error?.code === 'unavailable');
    const opens = a.t.sent.filter((s) => s.op === 'doc.open').length;
    await settle(40);
    expect(a.t.sent.filter((s) => s.op === 'doc.open').length).toBe(opens); // waits first
    await until(() => host.text() === 'rs', 3000);
    expect(a.p.status.get().phase).toBe('synced');
  });

  it('shows the conflict notice the daemon sends, and a change on disk', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.t.deliver('conflict', new TextEncoder().encode('the file changed on disk while you had unsaved changes'));
    await until(() => a.p.status.get().notice?.kind === 'conflict');
    expect(a.p.status.get().notice).toEqual({ kind: 'conflict', message: 'the file changed on disk while you had unsaved changes' });
    a.p.dismissNotice();
    a.t.deliver('reloaded', new Uint8Array());
    await until(() => a.p.status.get().notice?.kind === 'changed_on_disk');
    a.t.deliver('something_newer', new Uint8Array([1]));
    await settle();
    expect(a.p.status.get().phase).toBe('synced');
  });

  it('notices a change on disk from the files event that comes with the reload', async () => {
    const host = setup('old');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    host.reload('new from disk');
    await settle();
    a.t.emit({ event: 'files', data: { workspace: WS, machine: MACHINE, worktree: null, paths: ['src/a.ts'] } });
    expect(a.p.text.toString()).toBe('new from disk');
    expect(a.p.status.get().notice).toEqual({ kind: 'changed_on_disk' });
    // Another file, another worktree, another machine: not this document.
    a.p.dismissNotice();
    a.t.emit({ event: 'files', data: { workspace: WS, machine: MACHINE, worktree: 'feature', paths: ['src/a.ts'] } });
    a.t.emit({ event: 'files', data: { workspace: WS, machine: 'ffffffffffffffffffffffffffffffff', worktree: null, paths: ['src/a.ts'] } });
    a.t.emit({ event: 'files', data: { workspace: WS, machine: MACHINE, worktree: null, paths: ['src/b.ts'] } });
    expect(a.p.status.get().notice).toBeNull();
  });

  it('tells its own save from a change made on disk', () => {
    const now = 100_000;
    expect(classifyFileChange(now, now - 1200, null)).toBe('own_save');
    expect(classifyFileChange(now, null, now - 1100)).toBe('peer_save');
    expect(classifyFileChange(now, now - OWN_SAVE_WINDOW_MS - 1, null)).toBe('external');
    expect(classifyFileChange(now, null, null)).toBe('external');
    // A reload from disk arrives next to its files event: not a save.
    expect(classifyFileChange(now, null, now - 30)).toBe('external');
    expect(classifyFileChange(now, now - 100, null)).toBe('external');
  });

  it('marks the document saving after a change and saved after the daemon wrote it', async () => {
    const host = setup('');
    const a = connect(host, 'a');
    await until(() => a.p.status.get().phase === 'synced');
    a.p.text.insert(0, 'z');
    expect(a.p.status.get().save).toBe('saving');
    a.t.deliver('saved', new Uint8Array());
    await until(() => !a.p.status.get().unsent);
    await until(() => a.p.status.get().save === 'saved');
  });
});
