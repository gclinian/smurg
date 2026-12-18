// The one door to the daemon's local API (DESIGN.md sections 11 and 12). Four implementations:
//  - TauriTransport: the desktop shell (`invoke('request')` + events); the shell adds the request id and the
//    owner auth, so the token never enters the webview;
//  - WsTransport: the daemon's `--ui-bridge` WebSocket (development, tests), exactly the socket's envelope;
//  - WebTransport (src/web/): the hosted page, a machine of its own with the core in WebAssembly;
//  - MockTransport: an in-memory fake daemon (unit tests, `pnpm dev:mock`).
// And one that sits on top of them: ViaTransport (via-transport.ts), the local API of another computer of the
// owner's account, reached through this computer's daemon (requests with `via`).
//
// Every request is typed from the generated `OpTypes`. Events are the generated `Event` union, but a daemon newer
// than this build may send event names or fields it does not know: consumers ignore what they do not handle.
import type { ErrorCode, Event, MachineId, OpName, OpTypes, RequestId, Topic, WorkspaceId } from './generated/index.ts';

export type Params<O extends OpName> = OpTypes[O]['params'];
export type Result<O extends OpName> = OpTypes[O]['result'];

/** The connection to the daemon, as every transport reports it (the Tauri shell's own states included). */
export type ConnectionState =
  | { readonly state: 'connecting' }
  | { readonly state: 'starting_daemon' }
  | { readonly state: 'connected' }
  | { readonly state: 'disconnected'; readonly retry_in_ms?: number; readonly message?: string }
  /** The Tauri shell found no `smurg` 0.8 to start (none, or only other versions such as a 0.7 on PATH). */
  | { readonly state: 'no_smurg'; readonly message?: string; readonly rejected?: readonly { readonly path: string; readonly version: string }[] };

export type TransportKind = 'tauri' | 'ws' | 'web' | 'mock';

/** Whether a newer smurg release exists (the desktop shell's `check_update`). */
export interface UpdateInfo {
  /** This app's version. */
  readonly current: string;
  /** The newest release's version, when it could be read. */
  readonly newest: string | null;
  /** `newest` is above `current`. */
  readonly available: boolean;
  /** Where the newest app for this computer is downloaded (an https address). */
  readonly download: string;
  /** The newest release's page. */
  readonly notes: string | null;
}

/** A failed request: the daemon's `{code, message}`, or the transport's own (`unavailable`, `daemon_not_running`). */
export class TransportError extends Error {
  readonly code: ErrorCode | (string & {});
  constructor(code: string, message: string) {
    super(message);
    this.name = 'TransportError';
    this.code = code;
  }
}

export function isTransportError(error: unknown, code?: string): error is TransportError {
  return error instanceof TransportError && (code === undefined || error.code === code);
}

/** Turns whatever a transport rejected with into a TransportError. */
export function toTransportError(error: unknown): TransportError {
  if (error instanceof TransportError) return error;
  if (error && typeof error === 'object' && 'code' in error && typeof (error as { code: unknown }).code === 'string') {
    const { code, message } = error as { code: string; message?: unknown };
    return new TransportError(code, typeof message === 'string' ? message : code);
  }
  return new TransportError('internal', error instanceof Error ? error.message : String(error));
}

export interface RequestOptions {
  /**
   * The request id to use. Only for a deliberate retry: the daemon derives mail and task ids from the caller and
   * the request id, so a retry with the same id stores the mail once. Left out, the transport makes a unique one.
   */
  readonly id?: RequestId;
  /**
   * Another computer of the owner's account that is to run the request (DESIGN.md section 6a). Only for a daemon
   * whose `status.api` is at least `API_COMPUTERS`: an older one ignores the field and would run the request itself.
   */
  readonly via?: MachineId;
}

export type Unlisten = () => void;

export interface Transport {
  readonly kind: TransportKind;
  request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>>;
  /**
   * `subscribe` on this connection. Remembered: after a reconnect the transport sends every subscription again
   * and only then tells its listeners `connected`, so a listener that reloads state cannot miss an event.
   */
  subscribe(topics: readonly Topic[], workspace?: WorkspaceId | null): Promise<void>;
  onEvent(listener: (event: Event) => void): Unlisten;
  connection(): ConnectionState;
  onConnection(listener: (state: ConnectionState) => void): Unlisten;
  /** `smurg://` links handed to the app (Tauri only; the others never call it). */
  onDeepLink(listener: (url: string) => void): Unlisten;
  /** The desktop app's own version; null outside the app (the bridge, the mock unless a test set one). */
  appVersion(): Promise<string | null>;
  /** Whether a newer release exists. Only the desktop app asks; elsewhere it rejects with `unavailable`. */
  checkUpdate(): Promise<UpdateInfo>;
  close(): void;
}

/**
 * A transport to this computer's own daemon: it also hands out the lines that came back from another computer of
 * the account (those that carry `via`), to the listeners of that computer only.
 */
export interface HostTransport extends Transport {
  onViaEvent(machine: MachineId, listener: (event: Event) => void): Unlisten;
}

/** The machine id a line from another computer carries (`via`), if any. */
export function viaOf(value: unknown): MachineId | null {
  if (!value || typeof value !== 'object') return null;
  const via = (value as { via?: unknown }).via;
  return typeof via === 'string' ? via : null;
}

/** Listener bookkeeping, connection state and remembered subscriptions shared by the transports. */
export abstract class BaseTransport implements HostTransport {
  abstract readonly kind: TransportKind;
  private readonly eventListeners = new Set<(event: Event) => void>();
  /** machine -> listeners for the lines that came back from that computer */
  private readonly viaListeners = new Map<MachineId, Set<(event: Event) => void>>();
  private readonly connectionListeners = new Set<(state: ConnectionState) => void>();
  private readonly linkListeners = new Set<(url: string) => void>();
  private state: ConnectionState = { state: 'connecting' };
  /** workspace (or '' for all) -> topics */
  private readonly subscriptions = new Map<string, readonly Topic[]>();

  abstract request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>>;
  abstract close(): void;

  async subscribe(topics: readonly Topic[], workspace?: WorkspaceId | null): Promise<void> {
    this.subscriptions.set(workspace ?? '', [...topics]);
    await this.sendSubscribe(topics, workspace ?? null);
  }

  private async sendSubscribe(topics: readonly Topic[], workspace: WorkspaceId | null): Promise<void> {
    const params: Params<'subscribe'> = workspace ? { workspace, topics: [...topics] } : { topics: [...topics] };
    await this.request('subscribe', params);
  }

  onEvent(listener: (event: Event) => void): Unlisten {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  /** Events that came back from another computer of the account (`via`): never given to `onEvent`'s listeners. */
  onViaEvent(machine: MachineId, listener: (event: Event) => void): Unlisten {
    let set = this.viaListeners.get(machine);
    if (!set) this.viaListeners.set(machine, (set = new Set()));
    set.add(listener);
    return () => {
      set.delete(listener);
      if (set.size === 0 && this.viaListeners.get(machine) === set) this.viaListeners.delete(machine);
    };
  }

  connection(): ConnectionState {
    return this.state;
  }

  onConnection(listener: (state: ConnectionState) => void): Unlisten {
    this.connectionListeners.add(listener);
    return () => this.connectionListeners.delete(listener);
  }

  onDeepLink(listener: (url: string) => void): Unlisten {
    this.linkListeners.add(listener);
    return () => this.linkListeners.delete(listener);
  }

  async appVersion(): Promise<string | null> {
    return null;
  }

  async checkUpdate(): Promise<UpdateInfo> {
    throw new TransportError('unavailable', 'only the desktop app checks for new versions');
  }

  /**
   * Hands an event to its listeners. One that carries `via` came from another computer of the account: only that
   * computer's listeners get it (this computer's model must never take another computer's `sessions` for its own).
   */
  protected emitEvent(event: Event): void {
    const via = viaOf(event);
    const listeners = via === null ? this.eventListeners : this.viaListeners.get(via);
    for (const listener of [...(listeners ?? [])]) {
      try {
        listener(event);
      } catch (error) {
        console.error('smurg: an event listener failed', error);
      }
    }
  }

  protected emitLink(url: string): void {
    for (const listener of [...this.linkListeners]) listener(url);
  }

  /** Sets the state; on (re)connect the remembered subscriptions are sent again first. */
  protected setConnection(next: ConnectionState): void {
    const wasConnected = this.state.state === 'connected';
    this.state = next;
    if (next.state === 'connected' && !wasConnected && this.subscriptions.size > 0) {
      const all = [...this.subscriptions].map(([ws, topics]) => this.sendSubscribe(topics, ws || null).catch(() => {}));
      void Promise.all(all).then(() => this.notifyConnection(next));
      return;
    }
    this.notifyConnection(next);
  }

  private notifyConnection(state: ConnectionState): void {
    if (this.state !== state) return; // superseded meanwhile
    for (const listener of [...this.connectionListeners]) listener(state);
  }
}

/** Request ids that never repeat, not even across reloads (mail and task ids derive from them). */
export function makeIdSource(prefix: string): () => string {
  const bytes = new Uint8Array(8);
  globalThis.crypto.getRandomValues(bytes);
  const random = [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
  let next = 1;
  return () => `${prefix}-${random}-${next++}`;
}

/** Is this an event the app knows how to read (a shape check of the envelope, not of the data)? */
export function asEvent(value: unknown): Event | null {
  if (!value || typeof value !== 'object') return null;
  const { event, data } = value as { event?: unknown; data?: unknown };
  if (typeof event !== 'string' || data === undefined || data === null || typeof data !== 'object') return null;
  return value as Event;
}
