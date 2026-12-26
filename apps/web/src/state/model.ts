// The app's data, kept current from the daemon: one store per kind of thing, filled by the list ops after every
// (re)connect and kept up to date by the subscribed events. Terminal output does not go through a store (it is
// high-volume and byte-addressed): terminal feeds register for their session with onOutput().
import { fromBase64 } from '../api/base64.ts';
import type {
  CloseOutcome,
  ComputerView,
  Event,
  FilesEvent,
  Grant,
  InboxAnswer,
  InboxItem,
  InboxItemId,
  MachineId,
  MailId,
  MailView,
  MembersResult,
  MemberView,
  Presence,
  RemovedMachineView,
  Role,
  MailPolicy,
  OwnPolicy,
  SessionId,
  SessionInfo,
  StatusResult,
  Task,
  Topic,
  WorkspaceId,
  WorkspaceRemoveResult,
} from '../api/generated/index.ts';
import { API_COMPUTERS, API_SETTINGS } from '../api/generated/limits.ts';
import { toTransportError, type ConnectionState, type Params, type Transport } from '../api/transport.ts';
import { createStore, type Store } from './store.ts';

export interface RosterState {
  readonly version: number;
  readonly members: readonly MemberView[];
  /** Machines the owner removed whose keys the signed roster still refuses (newest first). */
  readonly removed: readonly RemovedMachineView[];
  /**
   * This machine's default grant for members without a grant of their own (DESIGN.md section 3 rule 2); null until
   * the daemon says it, and for a daemon of an older smurg, which has no default grant (never a guessed one).
   */
  readonly defaultGrant: Grant | null;
}

const EMPTY_ROSTER: RosterState = { version: 0, members: [], removed: [], defaultGrant: null };

/**
 * The daemon runs an older smurg: its `status` has no `api` (smurg 0.8.3) or one below API_SETTINGS. It has no
 * default grant, no `settings.set` and no "always" for held tasks, so the app shows none of them.
 */
export function olderDaemon(status: Pick<StatusResult, 'api'> | null): boolean {
  return status !== null && (status.api ?? 0) < API_SETTINGS;
}

/**
 * The daemon knows the computers of one account (DESIGN.md section 6a): `via`, `computer.*`, the `computers` topic.
 * Never send any of them to a daemon for which this is false: an older one would run a `via` request itself.
 */
export function hasComputers(status: Pick<StatusResult, 'api'> | null): boolean {
  return status !== null && (status.api ?? 0) >= API_COMPUTERS;
}

export interface AppModelOptions {
  /**
   * The model of this computer's own daemon: it follows the account's other computers (the `computers` topic, when
   * the daemon has it). Not for the model of another computer viewed through this one.
   */
  readonly local?: boolean;
  /** Where the chosen workspace is remembered (each computer has its own). */
  readonly workspaceKey?: string;
  /** The workspace to open first (a workspace of another computer chosen in the picker). */
  readonly workspace?: WorkspaceId | null;
}

export interface LoadState {
  readonly state: 'idle' | 'loading' | 'ready' | 'error';
  readonly error?: string;
}

export interface DecodedOutput {
  readonly offset: number;
  readonly data: Uint8Array;
}

/**
 * Every topic the app follows. Not `doc`: the daemon sends a document's events only to the connection that opened
 * it, whatever it subscribed to (each open document's DocProvider reads them from the transport).
 */
export const APP_TOPICS: readonly Topic[] = ['sessions', 'output', 'roster', 'presence', 'inbox', 'mail', 'tasks', 'files'];

const WORKSPACE_KEY = 'smurg.workspace';
/** Where the workspace chosen on another computer of the account is remembered. */
export const remoteWorkspaceKey = (machine: MachineId): string => `${WORKSPACE_KEY}.${machine}`;
/** When an unreachable machine's session list is asked for again: about two minutes in all. */
const LIST_RETRY_MS = [1_000, 2_000, 4_000, 8_000, 15_000, 30_000, 30_000, 30_000];

export const outputKey = (machine: MachineId, session: SessionId): string => `${machine}/${session}`;

export class AppModel {
  readonly transport: Transport;
  readonly connection: Store<ConnectionState>;
  readonly status = createStore<StatusResult | null>(null);
  readonly workspaceId = createStore<WorkspaceId | null>(null);
  readonly roster = createStore<RosterState>(EMPTY_ROSTER);
  readonly sessions = createStore<Readonly<Record<MachineId, readonly SessionInfo[]>>>({});
  /**
   * Every session seen per machine, never removed while the app runs: when a machine goes offline its daemon's list
   * of it empties, but an open pane still shows what it was (and says the machine is offline).
   */
  readonly seenSessions = createStore<Readonly<Record<MachineId, readonly SessionInfo[]>>>({});
  /** Machines whose session list could not be read, with the error code (`forbidden`, `unavailable`, …). */
  readonly sessionErrors = createStore<Readonly<Record<MachineId, string>>>({});
  readonly presence = createStore<Readonly<Record<MachineId, readonly Presence[]>>>({});
  readonly inbox = createStore<readonly InboxItem[]>([]);
  readonly mail = createStore<readonly MailView[]>([]);
  readonly tasks = createStore<readonly Task[]>([]);
  readonly load = createStore<LoadState>({ state: 'idle' });
  private readonly outputListeners = new Map<string, Set<(output: DecodedOutput) => void>>();
  private readonly filesListeners = new Set<(event: FilesEvent) => void>();
  private readonly reconnectListeners = new Set<() => void>();
  private readonly unlisten: (() => void)[] = [];
  /** Machines whose list is asked for again (it was `unavailable`), with the attempt and the timer. */
  private readonly listRetries = new Map<MachineId, { attempt: number; timer: ReturnType<typeof setTimeout> | null }>();
  private loads = 0;
  private readonly local: boolean;
  private readonly workspaceKey: string;
  /** The `computers` topic was asked for (once: the transport sends it again after a reconnect). */
  private followsComputers = false;

  constructor(transport: Transport, options: AppModelOptions = {}) {
    this.transport = transport;
    this.local = options.local ?? false;
    this.workspaceKey = options.workspaceKey ?? WORKSPACE_KEY;
    if (options.workspace) this.workspaceId.set(options.workspace);
    this.connection = createStore(transport.connection());
    this.sessions.subscribe(() => {
      const now = this.sessions.get();
      this.seenSessions.set((seen) => {
        let next: Record<MachineId, readonly SessionInfo[]> | null = null;
        for (const [machine, list] of Object.entries(now)) {
          if (list.length === 0) continue;
          let merged = seen[machine] ?? [];
          for (const s of list) merged = upsert(merged, s, (x) => x.id === s.id);
          next = { ...(next ?? seen), [machine]: merged };
        }
        return next ?? seen;
      });
    });
  }

  /** Starts following the transport; loads now if it is connected. */
  start(): void {
    this.unlisten.push(this.transport.onEvent((event) => this.handle(event)));
    this.unlisten.push(
      this.transport.onConnection((state) => {
        const was = this.connection.get().state;
        this.connection.set(state);
        if (state.state === 'connected' && was !== 'connected') {
          void this.reload();
          for (const listener of [...this.reconnectListeners]) listener();
        }
      }),
    );
    if (this.transport.connection().state === 'connected') void this.reload();
  }

  dispose(): void {
    for (const unlisten of this.unlisten.splice(0)) unlisten();
    for (const retry of this.listRetries.values()) if (retry.timer) clearTimeout(retry.timer);
    this.listRetries.clear();
  }

  thisMachine(): MachineId | null {
    return this.status.get()?.machine_id ?? null;
  }

  /**
   * What takes a request to a machine's side of the workspace shown: the workspace, and `machine` unless it is this
   * machine (the daemon then acts locally). The workspace is always named: a daemon with more than one workspace
   * refuses a request that names none ("there are several workspaces"), also for a session of its own.
   */
  machineParam(machine: MachineId): { workspace?: WorkspaceId; machine?: MachineId } {
    return { ...this.ws(), ...(machine === this.thisMachine() ? {} : { machine }) };
  }

  private ws(): { workspace?: WorkspaceId } {
    const id = this.workspaceId.get();
    return id ? { workspace: id } : {};
  }

  // ---- loading ---------------------------------------------------------------------------------------------

  async reload(): Promise<void> {
    const run = ++this.loads;
    this.load.set({ state: 'loading' });
    try {
      const status = await this.transport.request('status', {});
      if (run !== this.loads) return;
      this.status.set(status);
      if (this.local && !this.followsComputers && hasComputers(status)) {
        this.followsComputers = true;
        await this.transport.subscribe(['computers']).catch(() => {
          this.followsComputers = false;
        });
        if (run !== this.loads) return;
      }
      const stored = readStored(this.workspaceKey);
      const chosen = status.workspaces.find((w) => w.id === this.workspaceId.get()) ?? status.workspaces.find((w) => w.id === stored) ?? status.workspaces[0] ?? null;
      this.workspaceId.set(chosen?.id ?? null);
      // A damaged workspace refuses every op: nothing to load; the banner says which file and that nothing was deleted.
      if (chosen && !chosen.damaged) await this.loadWorkspace(chosen.id, run);
      else if (chosen) this.clearWorkspace();
      if (run === this.loads) this.load.set({ state: 'ready' });
    } catch (error) {
      if (run === this.loads) this.load.set({ state: 'error', error: toTransportError(error).message });
    }
  }

  private async loadWorkspace(workspace: WorkspaceId, run: number): Promise<void> {
    // Subscribe before listing, so nothing that changes in between is missed.
    await this.transport.subscribe(APP_TOPICS, workspace);
    const [members, inbox, mail, tasks] = await Promise.all([
      this.transport.request('members', { workspace }),
      this.transport.request('inbox.list', { workspace }),
      this.transport.request('mail.list', { workspace }),
      this.transport.request('task.list', { workspace }),
    ]);
    if (run !== this.loads) return;
    this.setRoster(members);
    this.inbox.set(inbox.items);
    this.mail.set(mail.messages);
    this.tasks.set(tasks.tasks);
    await this.refreshAllSessions();
  }

  /**
   * The roster as a `members` answer (or a `roster` event) says it is. One without a default grant (a daemon of an
   * older smurg) keeps the one known, which is none for such a daemon: nothing is guessed.
   */
  setRoster(r: Pick<MembersResult, 'roster_version' | 'members' | 'removed_machines'> & { default_grant?: Grant }): void {
    this.roster.set({ version: r.roster_version, members: r.members, removed: r.removed_machines, defaultGrant: r.default_grant ?? this.roster.get().defaultGrant });
  }

  private clearWorkspace(): void {
    this.roster.set(EMPTY_ROSTER);
    this.inbox.set([]);
    this.mail.set([]);
    this.tasks.set([]);
    this.sessions.set({});
  }

  async selectWorkspace(id: WorkspaceId): Promise<void> {
    if (id === this.workspaceId.get()) return;
    writeStored(this.workspaceKey, id);
    this.workspaceId.set(id);
    this.sessions.set({});
    this.presence.set({});
    await this.reload();
  }

  /**
   * `status` again (this machine's relay connection, the workspaces), without reloading the rest. When no workspace
   * was chosen and the daemon has one now (made outside this window), everything is loaded: the window leaves its
   * welcome page.
   */
  async refreshStatus(): Promise<void> {
    try {
      const status = await this.transport.request('status', {});
      if (this.workspaceId.get() === null && status.workspaces.length > 0 && this.load.get().state === 'ready') {
        await this.reload();
        return;
      }
      this.status.set(status);
    } catch {
      // the next reload or roster event tries again
    }
  }

  async refreshAllSessions(): Promise<void> {
    const me = this.thisMachine();
    const machines = new Set<MachineId>(me ? [me] : []);
    for (const member of this.roster.get().members) for (const m of member.machines) if (m.online && !m.browser) machines.add(m.machine_id);
    await Promise.all([...machines].map((m) => this.refreshSessions(m)));
  }

  async refreshSessions(machine: MachineId): Promise<void> {
    try {
      const result = await this.transport.request('session.list', { ...this.ws(), ...this.machineParam(machine) });
      this.sessions.set((all) => ({ ...all, [result.machine || machine]: result.sessions }));
      this.sessionErrors.set((all) => {
        if (!(machine in all)) return all;
        const { [machine]: _gone, ...rest } = all;
        return rest;
      });
      this.stopListRetry(machine);
    } catch (error) {
      const code = toTransportError(error).code;
      this.sessionErrors.set((all) => ({ ...all, [machine]: code }));
      if (code === 'unavailable' || code === 'timeout') this.retryList(machine);
      else this.stopListRetry(machine);
    }
  }

  /**
   * A machine that just came online is often not reachable for a moment (its channel is still being opened), and
   * nothing else asks again until it sends a `sessions` event, which it does only when one of its sessions changes:
   * ask again, sooner first, while it is listed as online.
   */
  private retryList(machine: MachineId): void {
    const retry = this.listRetries.get(machine) ?? { attempt: 0, timer: null };
    if (retry.timer || retry.attempt >= LIST_RETRY_MS.length) return;
    const delay = LIST_RETRY_MS[retry.attempt] as number;
    retry.attempt += 1;
    retry.timer = setTimeout(() => {
      retry.timer = null;
      if (machine === this.thisMachine() || this.isOffline(machine)) return this.stopListRetry(machine);
      void this.refreshSessions(machine);
    }, delay);
    this.listRetries.set(machine, retry);
  }

  private stopListRetry(machine: MachineId): void {
    const retry = this.listRetries.get(machine);
    if (retry?.timer) clearTimeout(retry.timer);
    this.listRetries.delete(machine);
  }

  // ---- events ----------------------------------------------------------------------------------------------

  private forThisWorkspace(workspace: WorkspaceId | undefined): boolean {
    const current = this.workspaceId.get();
    return !workspace || !current || workspace === current;
  }

  handle(event: Event): void {
    const data = event.data as { workspace?: WorkspaceId };
    if (!this.forThisWorkspace(data.workspace)) return;
    switch (event.event) {
      case 'sessions': {
        const { machine, sessions } = event.data;
        // An offline machine's empty list is "unknown", not "none": its open panes wait for it to be back.
        if (sessions.length === 0 && this.isOffline(machine)) this.forgetSessions(machine);
        else {
          this.sessions.set((all) => ({ ...all, [machine]: sessions }));
          this.sessionErrors.set((all) => {
            if (!(machine in all)) return all;
            const { [machine]: _gone, ...rest } = all;
            return rest;
          });
          this.stopListRetry(machine);
        }
        return;
      }
      case 'output': {
        const listeners = this.outputListeners.get(outputKey(event.data.machine, event.data.session));
        if (!listeners || listeners.size === 0) return;
        const decoded: DecodedOutput = { offset: event.data.offset, data: fromBase64(event.data.data) };
        for (const listener of [...listeners]) listener(decoded);
        return;
      }
      case 'roster': {
        const before = new Set(this.roster.get().members.flatMap((m) => m.machines.filter((x) => x.online).map((x) => x.machine_id)));
        this.setRoster(event.data);
        for (const member of event.data.members) for (const m of member.machines) if (!m.online && m.machine_id !== this.thisMachine()) this.forgetSessions(m.machine_id);
        // The relay connection of this machine (WorkspaceInfo.online) is in `status`, which no event carries.
        void this.refreshStatus();
        for (const member of event.data.members) {
          for (const m of member.machines) if (m.online && !m.browser && !before.has(m.machine_id) && m.machine_id !== this.thisMachine()) void this.refreshSessions(m.machine_id);
        }
        return;
      }
      case 'presence':
        this.presence.set((all) => ({ ...all, [event.data.machine]: event.data.presence }));
        return;
      case 'inbox':
        this.inbox.set(event.data.items);
        return;
      case 'mail': {
        const view = event.data.mail;
        this.mail.set((all) => upsert(all, view, (m) => m.mail.id === view.mail.id));
        return;
      }
      case 'tasks': {
        const task = event.data.task;
        this.tasks.set((all) => upsert(all, task, (t) => t.id === task.id));
        return;
      }
      case 'files':
        for (const listener of [...this.filesListeners]) listener(event.data);
        return;
      case 'computers': {
        const { computers, online, error } = event.data;
        this.status.set((s) => (s ? withComputers(s, computers, online, error ?? null) : s));
        return;
      }
      default:
        // `doc` (each open document's DocProvider listens on the transport) and anything newer than this build.
        return;
    }
  }

  private isOffline(machine: MachineId): boolean {
    if (machine === this.thisMachine()) return false;
    return !this.roster.get().members.some((m) => m.machines.some((x) => x.machine_id === machine && x.online));
  }

  private forgetSessions(machine: MachineId): void {
    this.sessions.set((all) => {
      if (!(machine in all)) return all;
      const { [machine]: _gone, ...rest } = all;
      return rest;
    });
  }

  onOutput(machine: MachineId, session: SessionId, listener: (output: DecodedOutput) => void): () => void {
    const key = outputKey(machine, session);
    let set = this.outputListeners.get(key);
    if (!set) this.outputListeners.set(key, (set = new Set()));
    set.add(listener);
    return () => {
      set.delete(listener);
      if (set.size === 0) this.outputListeners.delete(key);
    };
  }

  onFiles(listener: (event: FilesEvent) => void): () => void {
    this.filesListeners.add(listener);
    return () => this.filesListeners.delete(listener);
  }

  /** After every reconnect (terminal feeds attach again). */
  onReconnect(listener: () => void): () => void {
    this.reconnectListeners.add(listener);
    return () => this.reconnectListeners.delete(listener);
  }

  // ---- actions ---------------------------------------------------------------------------------------------

  async answerInbox(item: InboxItemId, answer: InboxAnswer): Promise<void> {
    const before = this.inbox.get();
    // Optimistic: the item goes at once; the `inbox` event that follows is the truth.
    this.inbox.set(before.filter((i) => i.id !== item));
    try {
      await this.transport.request('inbox.answer', { ...this.ws(), item, answer });
    } catch (error) {
      this.inbox.set((now) => (now.some((i) => i.id === item) ? now : before.filter((i) => i.id === item).concat(now).sort((a, b) => a.created_at - b.created_at)));
      throw toTransportError(error);
    }
  }

  async setGrant(member: string, change: { role?: Role; mail?: MailPolicy }): Promise<void> {
    const params: Params<'grant.set'> = { ...this.ws(), member };
    if (change.role) params.role = change.role;
    if (change.mail) params.mail = change.mail;
    const result = await this.transport.request('grant.set', params);
    this.roster.set((r) => ({ ...r, members: r.members.map((m) => (m.user_id === result.user_id ? { ...m, grant: result.grant, grant_is_default: false } : m)) }));
  }

  /** Removes a member's own grant: they follow this machine's default again (`smurg grant <member> --reset`). */
  async resetGrant(member: string): Promise<void> {
    const result = await this.transport.request('grant.set', { ...this.ws(), member, reset: true });
    this.roster.set((r) => ({ ...r, members: r.members.map((m) => (m.user_id === result.user_id ? { ...m, grant: result.grant, grant_is_default: true } : m)) }));
  }

  /** Sets this machine's default grant for members without a grant of their own (every workspace). */
  async setDefaultGrant(change: { role?: Role; mail?: MailPolicy }): Promise<void> {
    const params: Params<'grant.default'> = {};
    if (change.role) params.role = change.role;
    if (change.mail) params.mail = change.mail;
    const { grant } = await this.transport.request('grant.default', params);
    this.roster.set((r) => ({ ...r, defaultGrant: grant, members: r.members.map((m) => (m.grant_is_default && !m.you ? { ...m, grant } : m)) }));
  }

  /**
   * Sets this machine's switches (`settings.set`): self-registration, the plugin's approval of agents' messages and
   * the default agent.
   */
  async setSettings(change: Params<'settings.set'>): Promise<void> {
    const result = await this.transport.request('settings.set', change);
    // The answer holds every setting: no `default_agent` in it means none is set (the first agent found).
    this.status.set((s) => {
      if (!s) return s;
      const { default_agent: _was, ...rest } = s;
      const agent = result.default_agent ? { default_agent: result.default_agent } : {};
      return { ...rest, auto_register: result.auto_register, approve_messages: result.approve_messages, share_conversations: result.share_conversations ?? true, ...agent };
    });
  }

  /** Lets another computer of the account use this one (also one that was blocked). */
  async allowComputer(machine: MachineId): Promise<void> {
    const { computers } = await this.transport.request('computer.allow', { machine });
    this.status.set((s) => (s ? { ...s, computers } : s));
  }

  /** Keeps another computer of the account out of this one; what it has open here closes. */
  async blockComputer(machine: MachineId): Promise<void> {
    const { computers } = await this.transport.request('computer.block', { machine });
    this.status.set((s) => (s ? { ...s, computers } : s));
  }

  /** Takes a computer of the account that is not online off the list. */
  async forgetComputer(machine: MachineId): Promise<void> {
    const { computers } = await this.transport.request('computer.forget', { machine });
    this.status.set((s) => (s ? { ...s, computers } : s));
  }

  /** What this computer lets the account's other computers do. */
  async setOwnComputers(policy: OwnPolicy): Promise<void> {
    const result = await this.transport.request('settings.set', { own_computers: policy });
    this.status.set((s) => (s ? { ...s, own_computers: result.own_computers } : s));
  }

  async startSession(params: Params<'session.start'>): Promise<SessionInfo> {
    const { session } = await this.transport.request('session.start', { ...this.ws(), ...params });
    this.sessions.set((all) => ({ ...all, [session.machine]: upsert(all[session.machine] ?? [], session, (s) => s.id === session.id) }));
    return session;
  }

  /**
   * Ends a session, takes a registered one off the list, or removes an ended one from it, on the machine it runs on
   * (that machine checks the role `agent`). An ended one leaves the list here at once; the machine's `sessions` event
   * says the same.
   */
  async closeSession(machine: MachineId, session: SessionId): Promise<CloseOutcome | null> {
    const result = await this.transport.request('session.close', { ...this.machineParam(machine), session });
    const outcome = result.outcome ?? null;
    if (outcome === 'removed' || outcome === 'left') {
      this.sessions.set((all) => ({ ...all, [machine]: (all[machine] ?? []).filter((s) => s.id !== session) }));
    }
    return outcome;
  }

  /**
   * Takes a workspace off this computer (`workspace.remove`; never its folder). Without `force` the daemon refuses
   * while sessions smurg started run in it (`conflict`, naming them). The app then shows what is left.
   */
  async removeWorkspace(workspace: WorkspaceId, force: boolean): Promise<WorkspaceRemoveResult> {
    const result = await this.transport.request('workspace.remove', { workspace, ...(force ? { force } : {}) });
    if (this.workspaceId.get() === workspace) {
      this.workspaceId.set(null);
      this.clearWorkspace();
    }
    await this.reload();
    return result;
  }

  async replyMail(id: MailId, body: string): Promise<void> {
    const { mail } = await this.transport.request('mail.reply', { id, body });
    const account = this.status.get()?.account;
    this.mail.set((all) => upsert(all, { mail, from_member: account?.name ?? '', from_email: account?.email ?? '', from_own: true, read: false, held: false, reply_command: '' }, (m) => m.mail.id === mail.id));
  }
}

function withComputers(status: StatusResult, computers: ComputerView[], online: boolean, error: string | null): StatusResult {
  const { computers_error: _old, ...rest } = status;
  return { ...rest, computers, computers_online: online, ...(error ? { computers_error: error } : {}) };
}

function upsert<T>(list: readonly T[], item: T, same: (x: T) => boolean): T[] {
  const index = list.findIndex(same);
  if (index < 0) return [...list, item];
  const next = [...list];
  next[index] = item;
  return next;
}

function readStored(key: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

function writeStored(key: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key, value);
  } catch {
    // storage unavailable: the choice lasts for this run
  }
}
