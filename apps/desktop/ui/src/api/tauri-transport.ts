// The desktop shell (apps/desktop/src-tauri). The shell holds the daemon connection and the owner token; the webview
// only ever calls these commands and listens to three events:
//   invoke('request', {op, params, id?, via?}) -> the op's result, or rejects with {code, message}
//   invoke('connection_state')             -> ConnectionState (once, on load)
//   invoke('take_pending_link')            -> a smurg:// link that started the app, or null
//   invoke('app_version')                  -> this app's version
//   invoke('check_update')                 -> UpdateInfo, or rejects with the reason (a string)
//   invoke('open_url', {url})              -> opens a web address in the browser (api/open-url.ts)
//   'smurg:event'      {event, data} lines from the daemon
//   'smurg:connection' ConnectionState changes
//   'smurg:deep-link'  a smurg:// link opened while the app runs
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen } from '@tauri-apps/api/event';
import type { OpName } from './generated/index.ts';
import {
  BaseTransport,
  asEvent,
  toTransportError,
  TransportError,
  type ConnectionState,
  type Params,
  type RequestOptions,
  type Result,
  type UpdateInfo,
} from './transport.ts';

export type InvokeFn = (command: string, args?: Record<string, unknown>) => Promise<unknown>;
export type ListenFn = (event: string, handler: (event: { payload: unknown }) => void) => Promise<() => void>;

export const SHELL_EVENTS = {
  daemon: 'smurg:event',
  connection: 'smurg:connection',
  deepLink: 'smurg:deep-link',
} as const;

const STATES = new Set(['connecting', 'starting_daemon', 'connected', 'disconnected', 'no_smurg']);

function asConnectionState(value: unknown): ConnectionState | null {
  if (!value || typeof value !== 'object') return null;
  const state = (value as { state?: unknown }).state;
  return typeof state === 'string' && STATES.has(state) ? (value as ConnectionState) : null;
}

export interface TauriTransportOptions {
  readonly invoke?: InvokeFn;
  readonly listen?: ListenFn;
}

export class TauriTransport extends BaseTransport {
  readonly kind = 'tauri' as const;
  private readonly invoke: InvokeFn;
  private readonly unlisteners: (() => void)[] = [];
  private closed = false;
  /** Resolves when the listeners are attached and the first state is known. */
  readonly ready: Promise<void>;

  constructor(options: TauriTransportOptions = {}) {
    super();
    this.invoke = options.invoke ?? ((command, args) => tauriInvoke(command, args));
    const listen: ListenFn = options.listen ?? ((event, handler) => tauriListen(event, handler));
    this.ready = this.start(listen);
  }

  private async start(listen: ListenFn): Promise<void> {
    const attach = async (name: string, handler: (payload: unknown) => void): Promise<void> => {
      const unlisten = await listen(name, (event) => handler(event.payload));
      if (this.closed) unlisten();
      else this.unlisteners.push(unlisten);
    };
    // Listeners first, then the current state and any pending link: nothing falls between the two.
    await Promise.all([
      attach(SHELL_EVENTS.daemon, (payload) => {
        const event = asEvent(payload);
        if (event) this.emitEvent(event);
      }),
      attach(SHELL_EVENTS.connection, (payload) => {
        const state = asConnectionState(payload);
        if (state) this.setConnection(state);
      }),
      attach(SHELL_EVENTS.deepLink, (payload) => {
        if (typeof payload === 'string') this.emitLink(payload);
      }),
    ]);
    const state = asConnectionState(await this.invoke('connection_state').catch(() => null));
    if (state) this.setConnection(state);
    const link = await this.invoke('take_pending_link').catch(() => null);
    if (typeof link === 'string') queueMicrotask(() => this.emitLink(link));
  }

  async request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>> {
    try {
      const args: Record<string, unknown> = { op, params };
      if (options?.id !== undefined) args['id'] = options.id;
      if (options?.via !== undefined) args['via'] = options.via;
      return (await this.invoke('request', args)) as Result<O>;
    } catch (error) {
      throw toTransportError(error);
    }
  }

  override async appVersion(): Promise<string | null> {
    const version = await this.invoke('app_version').catch(() => null);
    return typeof version === 'string' ? version : null;
  }

  override async checkUpdate(): Promise<UpdateInfo> {
    let answer: unknown;
    try {
      answer = await this.invoke('check_update');
    } catch (error) {
      // The shell rejects with the reason as a string.
      throw typeof error === 'string' ? new TransportError('unavailable', error) : toTransportError(error);
    }
    const info = asUpdateInfo(answer);
    if (!info) throw new TransportError('internal', 'the shell answered the update check with something else');
    return info;
  }

  close(): void {
    this.closed = true;
    for (const unlisten of this.unlisteners.splice(0)) unlisten();
  }
}

function asUpdateInfo(value: unknown): UpdateInfo | null {
  if (!value || typeof value !== 'object') return null;
  const v = value as Record<string, unknown>;
  const text = (x: unknown): x is string => typeof x === 'string';
  const textOrNull = (x: unknown): x is string | null | undefined => x === null || x === undefined || typeof x === 'string';
  if (!text(v['current']) || !textOrNull(v['newest']) || typeof v['available'] !== 'boolean' || !text(v['download']) || !textOrNull(v['notes'])) return null;
  return { current: v['current'], newest: v['newest'] ?? null, available: v['available'], download: v['download'], notes: v['notes'] ?? null };
}

/** True inside the Tauri webview. */
export function inTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}
