// The daemon's `--ui-bridge` WebSocket (DESIGN.md section 12): `ws://127.0.0.1:<port>/?token=<owner token>`, one
// JSON message per frame (a frame holding several newline-separated messages is read too), exactly the socket's
// envelope: request `{id, op, params, auth}` with `auth = {owner: <token>}`, response `{id, ok, result | error}`,
// event `{event, data}`; `via` on a request for another computer of the account, and on every line that came back
// from one. Reconnects with backoff; requests made while disconnected fail with `unavailable`.
import type { OpName, RequestId } from './generated/index.ts';
import {
  BaseTransport,
  TransportError,
  asEvent,
  makeIdSource,
  type Params,
  type RequestOptions,
  type Result,
} from './transport.ts';

/** The part of the WebSocket API used here (the browser's, or the `ws` package's in Node tests). */
export interface WebSocketLike {
  readonly readyState: number;
  onopen: ((event: unknown) => void) | null;
  onclose: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}
export type WebSocketFactory = (url: string) => WebSocketLike;

export interface WsTransportOptions {
  /** `ws://127.0.0.1:<port>/`; the token is added as `?token=`. */
  readonly url: string;
  readonly token: string;
  readonly createSocket?: WebSocketFactory;
  /** First reconnect delay; doubles up to `maxBackoffMs`. */
  readonly backoffMs?: number;
  readonly maxBackoffMs?: number;
}

const OPEN = 1;

interface Waiter {
  resolve(value: unknown): void;
  reject(error: unknown): void;
}

export function bridgeUrl(url: string, token: string): string {
  const parsed = new URL(url);
  parsed.searchParams.set('token', token);
  return parsed.toString();
}

export class WsTransport extends BaseTransport {
  readonly kind = 'ws' as const;
  private readonly options: WsTransportOptions;
  private readonly createSocket: WebSocketFactory;
  private readonly nextId = makeIdSource('ui');
  private socket: WebSocketLike | null = null;
  private readonly pending = new Map<string, Waiter>();
  private backoff: number;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private closed = false;

  constructor(options: WsTransportOptions) {
    super();
    this.options = options;
    this.createSocket = options.createSocket ?? ((url) => new WebSocket(url) as unknown as WebSocketLike);
    this.backoff = options.backoffMs ?? 250;
    this.connect();
  }

  private connect(): void {
    if (this.closed) return;
    this.setConnection({ state: 'connecting' });
    let socket: WebSocketLike;
    try {
      socket = this.createSocket(bridgeUrl(this.options.url, this.options.token));
    } catch (error) {
      this.scheduleReconnect(error instanceof Error ? error.message : String(error));
      return;
    }
    this.socket = socket;
    socket.onopen = () => {
      if (this.socket !== socket) return;
      this.backoff = this.options.backoffMs ?? 250;
      this.setConnection({ state: 'connected' });
    };
    socket.onmessage = (message) => {
      if (this.socket !== socket) return;
      const text = typeof message.data === 'string' ? message.data : String(message.data);
      for (const line of text.split('\n')) if (line.trim() !== '') this.receive(line);
    };
    socket.onerror = () => {
      // onclose follows and carries the reconnect
    };
    socket.onclose = () => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.failPending('the connection to the daemon closed');
      this.scheduleReconnect('the connection to the daemon closed');
    };
  }

  private scheduleReconnect(message: string): void {
    if (this.closed) return;
    const delay = this.backoff;
    this.backoff = Math.min(this.backoff * 2, this.options.maxBackoffMs ?? 5000);
    this.setConnection({ state: 'disconnected', retry_in_ms: delay, message });
    this.timer = setTimeout(() => {
      this.timer = null;
      this.connect();
    }, delay);
  }

  private receive(line: string): void {
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      console.warn('smurg: ignored a message that is not JSON');
      return;
    }
    const event = asEvent(value);
    if (event) {
      this.emitEvent(event);
      return;
    }
    const response = value as { id?: RequestId; ok?: unknown; result?: unknown; error?: { code?: unknown; message?: unknown } | null };
    if (response.id === undefined) return;
    const waiter = this.pending.get(keyOf(response.id));
    if (!waiter) return;
    this.pending.delete(keyOf(response.id));
    if (response.ok === true) waiter.resolve(response.result ?? {});
    else {
      const code = typeof response.error?.code === 'string' ? response.error.code : 'internal';
      const text = typeof response.error?.message === 'string' ? response.error.message : code;
      waiter.reject(new TransportError(code, text));
    }
  }

  private failPending(message: string): void {
    const waiters = [...this.pending.values()];
    this.pending.clear();
    for (const waiter of waiters) waiter.reject(new TransportError('unavailable', message));
  }

  request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>> {
    const socket = this.socket;
    if (!socket || socket.readyState !== OPEN) {
      return Promise.reject(new TransportError('unavailable', 'not connected to the smurg daemon'));
    }
    const id = options?.id ?? this.nextId();
    if (this.pending.has(keyOf(id))) return Promise.reject(new TransportError('conflict', 'a request with this id is already waiting'));
    return new Promise<Result<O>>((resolve, reject) => {
      this.pending.set(keyOf(id), { resolve: resolve as (value: unknown) => void, reject });
      try {
        const envelope: Record<string, unknown> = { id, op, params, auth: { owner: this.options.token } };
        if (options?.via !== undefined) envelope['via'] = options.via;
        socket.send(JSON.stringify(envelope));
      } catch (error) {
        this.pending.delete(keyOf(id));
        reject(new TransportError('unavailable', error instanceof Error ? error.message : String(error)));
      }
    });
  }

  close(): void {
    this.closed = true;
    if (this.timer) clearTimeout(this.timer);
    const socket = this.socket;
    this.socket = null;
    this.failPending('the transport was closed');
    socket?.close();
    this.setConnection({ state: 'disconnected', message: 'closed' });
  }
}

function keyOf(id: RequestId): string {
  return typeof id === 'number' ? `n:${id}` : `s:${id}`;
}
