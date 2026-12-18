// The local API of another computer of the owner's account (DESIGN.md section 6a), reached through this computer's
// daemon: every request goes out with `via: <machine>`, and the lines that come back carry it. The local daemon
// keeps one connection to that computer for this app's connection, opened by the first such request; when it ends
// (the computer went offline, blocked this one, its daemon stopped) the app gets a `via` event and everything
// subscribed, attached or opened there is gone.
//
// So this transport has a connection state of its own. It is `connected` once the other computer answered `status`
// as the machine asked for and the remembered subscriptions were sent there again; on the `via` event, or when the
// base reconnects (a new base connection has no link), it is `disconnected` (the reason is its `message`) and asks
// `status` again with backoff. The same rule as BaseTransport.setConnection: subscriptions first, then `connected`,
// so a model that reloads on `connected` misses no event.
//
// Only for a local daemon whose `status.api` is at least API_COMPUTERS: an older one ignores `via` and would run
// the requests itself (the machine id check below would then refuse to report `connected`).
import type { Event, MachineId, OpName, Topic, WorkspaceId } from './generated/index.ts';
import {
  TransportError,
  toTransportError,
  type ConnectionState,
  type HostTransport,
  type Params,
  type RequestOptions,
  type Result,
  type Transport,
  type TransportKind,
  type Unlisten,
  type UpdateInfo,
} from './transport.ts';

export interface ViaTransportOptions {
  /** The waits between attempts to reach the computer again: 1 s, 2 s, 4 s, then 10 s. */
  readonly backoffMs?: readonly number[];
  /** The wait after the computer refused this one (`forbidden`: it waits for approval, blocked, off). */
  readonly refusedMs?: number;
}

const BACKOFF_MS: readonly number[] = [1_000, 2_000, 4_000, 10_000];
const REFUSED_MS = 30_000;

export class ViaTransport implements Transport {
  readonly kind: TransportKind;
  readonly machine: MachineId;
  private readonly base: HostTransport;
  private readonly backoffMs: readonly number[];
  private readonly refusedMs: number;
  private readonly eventListeners = new Set<(event: Event) => void>();
  private readonly connectionListeners = new Set<(state: ConnectionState) => void>();
  private readonly unlisten: Unlisten[] = [];
  /** workspace (or '' for all) -> topics */
  private readonly subscriptions = new Map<string, readonly Topic[]>();
  private state: ConnectionState = { state: 'connecting' };
  private attempt = 0;
  /** Counts the attempts: an answer to an attempt that was overtaken counts for nothing. */
  private run = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private closed = false;

  constructor(base: HostTransport, machine: MachineId, options: ViaTransportOptions = {}) {
    this.base = base;
    this.machine = machine;
    this.kind = base.kind;
    this.backoffMs = options.backoffMs ?? BACKOFF_MS;
    this.refusedMs = options.refusedMs ?? REFUSED_MS;
    this.unlisten.push(base.onViaEvent(machine, (event) => this.receive(event)));
    this.unlisten.push(base.onConnection((state) => this.baseChanged(state)));
    if (base.connection().state === 'connected') void this.probe();
  }

  // ---- the link --------------------------------------------------------------------------------------------

  private receive(event: Event): void {
    if (this.closed) return;
    if (event.event === 'via') {
      this.lost(event.data.reason);
      return;
    }
    for (const listener of [...this.eventListeners]) {
      try {
        listener(event);
      } catch (error) {
        console.error('smurg: an event listener failed', error);
      }
    }
  }

  private baseChanged(state: ConnectionState): void {
    if (this.closed) return;
    if (state.state === 'connected') {
      // A new connection to this computer's daemon has no link to the other computer: open one again.
      this.attempt = 0;
      void this.probe();
      return;
    }
    this.stopTimer();
    this.run++;
    this.setState({ state: 'disconnected', ...('message' in state && state.message ? { message: state.message } : {}) });
  }

  /** The link ended (`via` event): say why, then try again. */
  private lost(reason: string): void {
    this.stopTimer();
    this.run++;
    this.attempt = 0;
    this.retryLater(reason, this.nextDelay());
  }

  private nextDelay(): number {
    const delay = this.backoffMs[Math.min(this.attempt, this.backoffMs.length - 1)] ?? 10_000;
    this.attempt++;
    return delay;
  }

  private retryLater(message: string, delay: number): void {
    this.setState({ state: 'disconnected', retry_in_ms: delay, message });
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.probe();
    }, delay);
  }

  private stopTimer(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }

  /** Asks the computer for its `status`, checks who answered, subscribes again, and only then says `connected`. */
  private async probe(): Promise<void> {
    if (this.closed) return;
    this.stopTimer();
    const run = ++this.run;
    if (this.state.state === 'connected') this.setState({ state: 'connecting' });
    try {
      const status = await this.base.request('status', {}, { via: this.machine });
      if (run !== this.run || this.closed) return;
      if (status.machine_id !== this.machine) {
        // A local daemon that does not know `via` ran the request itself: nothing it says is that computer's.
        throw new TransportError('wrong_machine', `another computer answered (${status.machine_name}): restart the smurg daemon on this computer`);
      }
      for (const [workspace, topics] of this.subscriptions) await this.sendSubscribe(topics, workspace || null);
      if (run !== this.run || this.closed) return;
      this.attempt = 0;
      this.setState({ state: 'connected' });
    } catch (error) {
      if (run !== this.run || this.closed) return;
      const e = toTransportError(error);
      // A refusal (waiting for approval, blocked, off) does not end by itself soon: ask again now and then.
      const delay = e.code === 'forbidden' || e.code === 'wrong_machine' ? this.refusedMs : this.nextDelay();
      this.retryLater(e.message, delay);
    }
  }

  private setState(next: ConnectionState): void {
    this.state = next;
    for (const listener of [...this.connectionListeners]) listener(next);
  }

  private async sendSubscribe(topics: readonly Topic[], workspace: WorkspaceId | null): Promise<void> {
    const params: Params<'subscribe'> = workspace ? { workspace, topics: [...topics] } : { topics: [...topics] };
    await this.base.request('subscribe', params, { via: this.machine });
  }

  // ---- Transport -------------------------------------------------------------------------------------------

  request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>> {
    if (this.closed) return Promise.reject(new TransportError('unavailable', 'this view of the other computer was closed'));
    // While the link is down a request would open a new one behind the probe's back, without the subscriptions.
    if (this.state.state !== 'connected') {
      const message = this.state.state === 'disconnected' && this.state.message ? this.state.message : 'not connected to that computer';
      return Promise.reject(new TransportError('unavailable', message));
    }
    return this.base.request(op, params, { ...(options?.id !== undefined ? { id: options.id } : {}), via: this.machine });
  }

  async subscribe(topics: readonly Topic[], workspace?: WorkspaceId | null): Promise<void> {
    this.subscriptions.set(workspace ?? '', [...topics]);
    if (this.state.state !== 'connected') return; // sent with the next link, before it reports `connected`
    await this.sendSubscribe(topics, workspace ?? null);
  }

  onEvent(listener: (event: Event) => void): Unlisten {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  connection(): ConnectionState {
    return this.state;
  }

  onConnection(listener: (state: ConnectionState) => void): Unlisten {
    this.connectionListeners.add(listener);
    return () => this.connectionListeners.delete(listener);
  }

  onDeepLink(listener: (url: string) => void): Unlisten {
    return this.base.onDeepLink(listener);
  }

  appVersion(): Promise<string | null> {
    return this.base.appVersion();
  }

  checkUpdate(): Promise<UpdateInfo> {
    return this.base.checkUpdate();
  }

  /** Stops trying, forgets the listeners and tells the local daemon to close the link (`computer.leave`). */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.stopTimer();
    this.run++;
    for (const unlisten of this.unlisten.splice(0)) unlisten();
    this.eventListeners.clear();
    this.connectionListeners.clear();
    this.state = { state: 'disconnected', message: 'closed' };
    if (this.base.connection().state === 'connected') void this.base.request('computer.leave', { machine: this.machine }).catch(() => {});
  }
}
