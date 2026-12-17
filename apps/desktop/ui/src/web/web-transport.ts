// The hosted page's door to smurg: no daemon on this computer, the page itself is a machine of the workspace. Its
// core (crates/smurg-web, in WebAssembly) speaks the daemon's local API to the page and the channels of section 6 to
// the computers; this file is its hands: sockets and HTTP to the relay, the clock, and the page's storage.
import type { OpName, RequestId } from '../api/generated/index.ts';
import {
  BaseTransport,
  TransportError,
  asEvent,
  makeIdSource,
  type Params,
  type RequestOptions,
  type Result,
} from '../api/transport.ts';
import type { CoreOut, WebNode } from 'smurg-web-core';

const TICK_MS = 500;

export interface WebTransportOptions {
  /** The relay's origin. */
  readonly relay: string;
  readonly node: WebNode;
  /** Keeps what the core wants to find next time (the browser's key, the workspaces). */
  readonly save: (text: string) => void;
  /** The login is over: the person `asked` for it, or the relay no longer knows it. */
  readonly onLoggedOut: (asked: boolean) => void;
  /** The same browser opened smurg in another tab: this one has stopped. */
  readonly onReplaced: () => void;
}

interface Waiter {
  resolve(value: unknown): void;
  reject(error: unknown): void;
}

export class WebTransport extends BaseTransport {
  readonly kind = 'web' as const;
  private readonly options: WebTransportOptions;
  private readonly nextId = makeIdSource('web');
  private readonly pending = new Map<string, Waiter>();
  private readonly sockets = new Map<number, WebSocket>();
  private readonly timer: ReturnType<typeof setInterval>;
  /** What the core wants done; an action may make it want more, so they go through a queue, in order. */
  private readonly queue: CoreOut[] = [];
  private running = false;
  private closed = false;
  private readonly wake = (): void => {
    if (document.visibilityState === 'visible') this.run((n, now) => n.wake(now));
  };

  constructor(options: WebTransportOptions) {
    super();
    this.options = options;
    this.timer = setInterval(() => this.run((n, now) => n.tick(now)), TICK_MS);
    window.addEventListener('online', this.wake);
    document.addEventListener('visibilitychange', this.wake);
    this.setConnection({ state: 'connected' });
    this.run((n, now) => n.tick(now));
  }

  private run(step: (node: WebNode, now: number) => CoreOut[]): void {
    if (this.closed) return;
    this.queue.push(...step(this.options.node, Date.now()));
    if (this.running) return;
    this.running = true;
    try {
      for (let out = this.queue.shift(); out; out = this.queue.shift()) this.act(out);
    } finally {
      this.running = false;
    }
  }

  private act(out: CoreOut): void {
    switch (out[0]) {
      case 'open':
        this.open(out[1], out[2]);
        return;
      case 'close': {
        const socket = this.sockets.get(out[1]);
        this.sockets.delete(out[1]);
        socket?.close();
        return;
      }
      case 'text':
      case 'binary': {
        const socket = this.sockets.get(out[1]);
        // What a closed socket cannot send is lost, as on any broken line: the core hears of the close.
        if (socket?.readyState === WebSocket.OPEN) socket.send(out[2] as string | Uint8Array<ArrayBuffer>);
        return;
      }
      case 'http':
        void this.http(out[1], out[2], out[3], out[4]);
        return;
      case 'line':
        this.receive(out[1]);
        return;
      case 'save':
        this.options.save(out[1]);
        return;
      case 'logged-out':
        this.options.onLoggedOut(false);
        return;
      case 'replaced':
        this.options.onReplaced();
        return;
    }
  }

  private open(id: number, path: string): void {
    const socket = new WebSocket(this.options.relay.replace(/^http/, 'ws') + path);
    socket.binaryType = 'arraybuffer';
    this.sockets.set(id, socket);
    const mine = (): boolean => this.sockets.get(id) === socket;
    socket.onmessage = ({ data }) => {
      if (!mine()) return;
      if (typeof data === 'string') this.run((n, now) => n.text(now, id, data));
      else this.run((n, now) => n.binary(now, id, new Uint8Array(data as ArrayBuffer)));
    };
    socket.onclose = () => {
      if (!mine()) return;
      this.sockets.delete(id);
      this.run((n, now) => n.closed(now, id));
    };
  }

  private async http(id: number, method: string, path: string, body: string | null): Promise<void> {
    let status = 0;
    let text = '';
    try {
      const response = await fetch(this.options.relay + path, {
        method,
        credentials: 'include',
        cache: 'no-store',
        ...(body === null ? {} : { body, headers: { 'content-type': 'application/json' } }),
      });
      text = await response.text();
      status = response.status;
    } catch {
      // no answer: status 0
    }
    this.run((n, now) => n.http(now, id, status, text));
  }

  private receive(line: string): void {
    const value: unknown = JSON.parse(line);
    const event = asEvent(value);
    if (event) return this.emitEvent(event);
    const response = value as { id?: RequestId; ok?: unknown; result?: unknown; error?: { code?: unknown; message?: unknown } | null };
    if (response.id === undefined) return;
    const waiter = this.pending.get(keyOf(response.id));
    if (!waiter) return;
    this.pending.delete(keyOf(response.id));
    if (response.ok === true) return waiter.resolve(response.result ?? {});
    const code = typeof response.error?.code === 'string' ? response.error.code : 'internal';
    waiter.reject(new TransportError(code, typeof response.error?.message === 'string' ? response.error.message : code));
  }

  request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>> {
    if (this.closed) return Promise.reject(new TransportError('unavailable', 'the page has stopped'));
    if (op === 'login.logout' && options?.via === undefined) return this.logout() as Promise<Result<O>>;
    const id = options?.id ?? this.nextId();
    if (this.pending.has(keyOf(id))) return Promise.reject(new TransportError('conflict', 'a request with this id is already waiting'));
    return new Promise<Result<O>>((resolve, reject) => {
      this.pending.set(keyOf(id), { resolve: resolve as (value: unknown) => void, reject });
      // The core takes no token: whoever runs this page is the person who is logged in.
      const line = JSON.stringify({ id, op, params, auth: { owner: '' }, ...(options?.via === undefined ? {} : { via: options.via }) });
      this.run((n, now) => n.line(now, line));
    });
  }

  /** The login is the browser's cookie at the relay. */
  private async logout(): Promise<object> {
    const response = await fetch(`${this.options.relay}/auth/logout`, { method: 'POST', credentials: 'include' }).catch(() => null);
    if (!response?.ok) throw new TransportError('unavailable', 'the relay could not be reached');
    this.options.onLoggedOut(true);
    return {};
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    clearInterval(this.timer);
    window.removeEventListener('online', this.wake);
    document.removeEventListener('visibilitychange', this.wake);
    for (const socket of this.sockets.values()) socket.close();
    this.sockets.clear();
    for (const waiter of this.pending.values()) waiter.reject(new TransportError('unavailable', 'the page has stopped'));
    this.pending.clear();
    this.setConnection({ state: 'disconnected', message: 'closed' });
  }
}

function keyOf(id: RequestId): string {
  return typeof id === 'number' ? `n:${id}` : `s:${id}`;
}
