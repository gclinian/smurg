// An in-memory fake daemon behind the Transport interface: unit tests (`live: false`, driven with tick()) and
// `pnpm dev:mock` (`live: true`: working sessions print, statuses move, typed text is echoed). It applies the
// rules the real daemon does where the screens depend on them: input only on this machine or with the `agent`
// role, resize only on this machine, offline machines are unreachable, held mail and tasks wait in the inbox, files
// change only with the `editor` role (or here), and every open text file is a real Yjs document (doc-host.ts) that
// simulated teammates edit with the roles this machine's owner gave them (mock-teammate.ts).
import { fromBase64, toBase64, utf8 } from '../base64.ts';
import type {
  AgentKind,
  AppPrompt,
  ComputerView,
  Event,
  FileEntry,
  FileRef,
  Grant,
  InboxItem,
  InviteView,
  JoinPending,
  MachineId,
  MailPolicy,
  MailView,
  MemberView,
  MembersResult,
  OpName,
  OwnAccess,
  OwnPolicy,
  PromptAuthor,
  RemovedMachineView,
  Role,
  SessionInfo,
  SessionTranscriptResult,
  Task,
  Topic,
  TranscriptCursor,
  TranscriptItem,
  WorkspaceInfo,
  WorktreeInfo,
} from '../generated/index.ts';
import { API_AGENTS, API_REMOVE, API_SHARED, API_TRANSCRIPT, PROMPT_MAX_BYTES } from '../generated/limits.ts';
import { AGENTS, AGENT_COMMAND, AGENT_NAME } from '../agents.ts';
import { BaseTransport, TransportError, type Params, type RequestOptions, type Result, type Unlisten } from '../transport.ts';
import { DocHost } from './doc-host.ts';
import * as fx from './fixtures.ts';
import { MockTeammate, type TeammateOptions } from './mock-teammate.ts';

interface OpenDoc {
  readonly host: DocHost;
  readonly machine: MachineId;
  readonly path: string;
  readonly teammates: MockTeammate[];
}

/** What the simulated teammates do in a file of this machine (dev:mock): Mei (editor) types, Ravi (viewer) reads. */
const TEAMMATES: Record<string, Omit<TeammateOptions, 'host'>[]> = {
  'src/currency.ts': [
    { id: 'u_mei', name: 'Mei', writable: true, line: '// Mei: JPY has no minor unit, so it is formatted with 0 decimals.' },
    { id: 'u_ravi', name: 'Ravi', writable: false },
  ],
  'README.md': [{ id: 'u_ravi', name: 'Ravi', writable: false }],
};

interface Terminal {
  /** Everything written, from offset `base`. */
  chunks: Uint8Array[];
  base: number;
  end: number;
  cols: number;
  rows: number;
  /** What was typed since the last Enter. */
  line: string;
  ticks: number;
}

export interface MockOptions {
  /** Timers: working sessions print, statuses change (dev:mock). Off in tests. */
  readonly live?: boolean;
  /** Delay of every answer in ms (dev:mock feels like a real daemon); 0 answers on the next microtask. */
  readonly latencyMs?: number;
  /** Start logged out with no workspace (the onboarding screens). */
  readonly empty?: boolean;
  /** The demo workspace's grants.json was damaged: its problem is shown and the machine's default starts closed
   *  (viewer, ask), as the daemon does. Defaults to `live`. */
  readonly damagedGrants?: boolean;
  /** The daemon runs an older smurg: `status` has no `api` and none of the settings of `LOCAL_API` 1. */
  readonly older?: boolean;
  /** The daemon runs smurg 0.8.4 or 0.8.5 (`api` 1): no computers of one account, `via` ignored. */
  readonly api1?: boolean;
  /** The daemon runs smurg 0.8.6 (`api` 2): no conversation of a registered session, no prompts for it. */
  readonly api2?: boolean;
  /** The daemon runs smurg 0.8.7 (`api` 3): only Claude Code, no `agents` nor `default_agent`. */
  readonly api3?: boolean;
  /** The daemon runs smurg 0.9.0 to 0.9.2 (`api` 4): no conversations of other computers, no `share_conversations`. */
  readonly api4?: boolean;
  /** The daemon runs smurg 0.9.3 or 0.9.4 (`api` 5): no `workspace.remove`, `session.close` only for its own sessions. */
  readonly api5?: boolean;
  /** The agents whose command the daemon finds (`status.agents`); all three by default. */
  readonly agents?: readonly AgentKind[];
  /**
   * This mock is another computer of the account (served to an outer mock's requests with `via`): a world of its
   * own with this machine id and name, these workspaces (none by default), only its owner in the roster and no
   * sessions, mail or tasks yet.
   */
  readonly computer?: { readonly id: MachineId; readonly name: string; readonly workspaces?: readonly WorkspaceInfo[]; readonly version?: string; readonly pid?: number; readonly log?: string };
  /**
   * This mock plays the hosted page's own core (`kind` is `web`): a browser, logged in at the relay. With `empty`
   * it is in no workspace yet and the account stays: the page's home, with the account's computers.
   */
  readonly web?: boolean;
}

/** Ops a computer refuses when another computer of the account asks (as the daemon). */
const NOT_VIA = new Set<string>(['stop', 'login.start', 'login.wait', 'login.cancel', 'login.dev', 'login.logout', 'hook', 'session.register', 'session.me', 'session.leave', 'session.wait']);

/** Another computer of the account the mock knows, and the world that answers for it (when it has one). */
interface MockComputer {
  view: ComputerView;
  world: MockTransport | null;
  /** The link this app's connection has there (its events come back with `via`). */
  link: Unlisten | null;
}

const TAIL_KEEP = 256 * 1024;
/** The most items one `session.transcript` answer carries (the daemon's TRANSCRIPT_ITEMS_MAX). */
const TRANSCRIPT_PAGE = 200;
/** How much of a conversation an answer without `after` reads (its end). */
const TRANSCRIPT_TAIL = 500;
/** How many prompts may wait for one session, and how many are kept (as the daemon). */
const PROMPTS_WAITING_MAX = 8;
const PROMPTS_KEEP = 20;
/** dev:mock: a prompt is handed over this long after it was written, and answered. */
const PROMPT_HANDOVER_MS = 2000;

/** A registered session's conversation file and the prompts written for it from the app. */
interface MockConversation {
  /** Changes when the Claude Code starts another conversation (`/clear`). */
  id: string;
  /** null: smurg does not know the file yet (no hook since it registered). */
  lines: TranscriptItem[] | null;
  prompts: AppPrompt[];
  nextPrompt: number;
  /** A hook of it waits for a wake. */
  listens: boolean;
}
const enc = (text: string): Uint8Array => utf8(text.replace(/\n/g, '\r\n'));

const WORKING_LINES = [
  '⏺ Read(src/currency.ts)\n  ⎿  Read 3 lines\n',
  '⏺ Edit(src/currency.test.ts)\n  ⎿  Added 18 lines\n',
  '⏺ Bash(pnpm test currency)\n',
  '  ⎿  ✓ formats USD (2 ms)\n     ✓ formats EUR (1 ms)\n     ✗ formats JPY without decimals\n',
  '⏺ The JPY case fails: the formatter is given minor units. Fixing the call site.\n',
  '\x1b[2m  ✻ Thinking…\x1b[0m\n',
];

/**
 * The ops for which the daemon must know the workspace: with several on the computer it refuses a request that
 * names none (`resolve_ws` in the daemon). The app names the workspace in each; the mock refuses like the daemon,
 * so a request that forgets it fails in the tests and not on a computer with two workspaces.
 */
const NEEDS_WORKSPACE: ReadonlySet<OpName> = new Set<OpName>([
  'invite.create',
  'invite.list',
  'invite.revoke',
  'member.remove',
  'machine.remove',
  'machine.forgive',
  'members',
  'grant.set',
  'inbox.list',
  'inbox.answer',
  'inbox.show',
  'session.start',
  'session.list',
  'session.attach',
  'session.input',
  'session.close',
  'agents',
  'worktree.list',
  'worktree.create',
  'worktree.remove',
  'files.list',
  'files.read',
  'files.write',
  'files.create',
  'files.rename',
  'files.delete',
  'doc.open',
  'doc.sync',
  'doc.update',
  'doc.awareness',
  'doc.close',
]);

export class MockTransport extends BaseTransport {
  readonly kind: 'mock' | 'web';
  /** The workspaces this browser asked for and waits to be let into (`join.start`, the hosted page). */
  joins: JoinPending[] = [];
  readonly options: MockOptions;
  account = fx.ME as typeof fx.ME | null;
  workspaces: WorkspaceInfo[];
  roster: MemberView[];
  sessions: Record<MachineId, SessionInfo[]>;
  mail: MailView[];
  tasks: Task[];
  inbox: InboxItem[];
  worktrees: Record<MachineId, WorktreeInfo[]>;
  files: Record<string, string>;
  /** Files that are not text, or too large for the editor. */
  bytes: Record<string, Uint8Array>;
  /** Empty directories made with files.create. */
  readonly dirs = new Set<string>();
  readonly docs = new Map<string, OpenDoc>();
  readonly terminals = new Map<string, Terminal>();
  readonly attached = new Set<string>();
  /** Every request as received (tests). */
  readonly log: { op: string; params: unknown; via?: MachineId }[] = [];
  private topics = new Set<Topic>();
  private timers: ReturnType<typeof setInterval>[] = [];
  private seq = 100;
  private loginPending = false;
  private rosterVersion = fx.WORKSPACE.roster_version;
  /** The machine's default grant for members without a grant of their own (`grant.default`). */
  defaultGrant: Grant = { ...fx.MEMBER_DEFAULT };
  /** The version the daemon says in `status`. */
  daemonVersion = '0.8.0-mock';
  /** How many times `stop` was asked (tests). */
  stops = 0;
  /** The machine's switches (`settings.set`). */
  autoRegister = true;
  approveMessages = true;
  /** Other members read the conversations of registered sessions here (`settings.set share_conversations`). */
  shareConversations = true;
  /** `default_agent` as `settings.set` set it; undefined: the first agent found. */
  defaultAgent: AgentKind | undefined = undefined;
  /** The demo's grants.json was damaged (dev:mock): the default starts closed and status reports it. */
  private grantsDamaged = false;
  private invites: InviteView[] = [];
  /** Removed machine keys the roster remembers, newest first (`machine.forgive` lets one join again). */
  readonly removedKeys: RemovedMachineView[];
  /** This machine (the demo's ian-laptop unless `computer` says otherwise). */
  readonly self: MachineId;
  readonly selfName: string;
  /** What this computer lets the account's other computers do (`settings.set own_computers`). */
  ownComputers: OwnPolicy = 'allow';
  /** This computer is in its account's room at the relay, or why not. */
  computersOnline = true;
  computersError: string | null = null;
  /** The account's other computers this one has met, by machine id, in the order they were met. */
  readonly computers = new Map<MachineId, MockComputer>();
  /** The registered sessions' conversations, by session id (`session.transcript`, `session.prompt`). */
  readonly conversations = new Map<string, MockConversation>();

  constructor(options: MockOptions = {}) {
    super();
    this.options = options;
    this.kind = options.web ? 'web' : 'mock';
    this.self = options.computer?.id ?? fx.M.ianLaptop;
    this.selfName = options.computer?.name ?? 'ian-laptop';
    this.daemonVersion = options.computer?.version ?? this.daemonVersion;
    // dev:mock also shows a workspace whose roster file is damaged and a problem of the demo workspace.
    this.grantsDamaged = Boolean((options.damagedGrants ?? options.live) && !options.empty);
    const demo: WorkspaceInfo = this.grantsDamaged ? { ...fx.WORKSPACE, problems: [...fx.DEMO_PROBLEMS] } : { ...fx.WORKSPACE };
    this.workspaces = options.empty ? [] : options.live ? [demo, { ...fx.DAMAGED_WORKSPACE }] : [demo];
    if (options.empty && !options.web) this.account = null;
    this.roster = fx.members();
    // As the daemon: a damaged grants.json closes the machine's default (viewer, ask) until the owner opens it.
    if (this.grantsDamaged) {
      this.defaultGrant = { ...fx.CLOSED };
      for (const m of this.roster) if (!m.you && m.grant_is_default) m.grant = { ...this.defaultGrant };
    }
    this.removedKeys = options.empty ? [] : fx.removedMachines();
    this.sessions = fx.sessions();
    this.mail = fx.mail();
    this.tasks = fx.tasks();
    this.inbox = options.empty ? [] : fx.inbox(this.mail, this.tasks, this.sessions);
    this.worktrees = { [fx.M.ianLaptop]: fx.worktrees(), [fx.M.mei]: [{ name: 'checkout-app', branch: 'main', dirty: false, main: true }] };
    this.files = fx.fileText();
    this.bytes = fx.fileBytes();
    if (options.computer) {
      // Another computer of the account: its own workspaces, its owner alone in the roster, nothing running yet.
      this.workspaces = [...(options.computer.workspaces ?? [])];
      this.roster = [{ user_id: fx.ME.user_id, name: fx.ME.name, email: fx.ME.email, role: 'owner', you: true, grant: null, grant_is_default: false, machines: [{ machine_id: this.self, name: this.selfName, online: true, this_machine: true, grants_for_you: null }] }];
      this.removedKeys.splice(0);
      this.sessions = { [this.self]: [] };
      this.mail = [];
      this.tasks = [];
      this.inbox = [];
      this.worktrees = { [this.self]: [{ name: this.workspaces[0]?.name ?? 'main', branch: 'main', dirty: false, main: true }] };
      this.grantsDamaged = false;
    }
    for (const list of Object.values(this.sessions)) for (const s of list) this.terminals.set(s.id, this.newTerminal(s));
    if (this.sessions[this.self]?.some((s) => s.id === fx.OWN_SESSION)) this.conversations.set(fx.OWN_SESSION, { id: 'c_1', lines: fx.ownConversation(), prompts: [], nextPrompt: 1, listens: true });
    // A registered Antigravity cannot be woken while idle: no hook of it waits (section 7b).
    if (this.sessions[this.self]?.some((s) => s.id === fx.AGY_SESSION)) this.conversations.set(fx.AGY_SESSION, { id: 'c_1', lines: fx.agyConversation(), prompts: [], nextPrompt: 1, listens: false });
    if (options.live && !options.computer && (!options.empty || options.web)) this.addDemoComputers();
    queueMicrotask(() => this.setConnection({ state: 'connected' }));
    if (options.live) {
      this.timers.push(setInterval(() => this.tick(), 900));
      this.timers.push(setInterval(() => this.stepTeammates(), 150));
    }
  }

  /** One step of every simulated teammate (dev:mock's timer; tests call it). */
  stepTeammates(): void {
    for (const open of this.docs.values()) for (const mate of open.teammates) mate.step();
  }

  /** A teammate joins a document (tests; dev:mock adds the ones of TEAMMATES when a file is first opened). */
  addTeammate(machine: MachineId, path: string, options: Omit<TeammateOptions, 'host'>): MockTeammate {
    const open = this.docFor(machine, path);
    const mate = new MockTeammate({ ...options, host: open.host });
    open.teammates.push(mate);
    return mate;
  }

  /** A machine goes offline or comes back (the roster says so; requests to it fail meanwhile). */
  setMachineOnline(id: MachineId, online: boolean): void {
    for (const member of this.roster) for (const m of member.machines) if (m.machine_id === id) m.online = online;
    if (!online) for (const open of this.docs.values()) if (open.machine === id) open.host.close('app');
    this.emitRoster();
  }

  /** Someone changes a file on disk: the machine reloads its open document (no one has unsaved changes here). */
  simulateDiskChange(machine: MachineId, path: string, text: string): void {
    this.files[path] = text;
    this.docs.get(this.docKey(machine, path))?.host.reload(text);
    this.emitFiles(machine, [path]);
  }

  /** The workspace the events name (the first one; the demo's when there is none). */
  private wsId(): string {
    return this.workspaces[0]?.id ?? fx.WORKSPACE.id;
  }

  // ---- the computers of one account ---------------------------------------------------------------------------

  /**
   * Another computer of the account comes to be known. `world` answers its requests (`via`); without one it can
   * be listed but not reached. Its workspaces are the world's while it lets this one in.
   */
  addComputer(view: Partial<ComputerView> & Pick<ComputerView, 'machine_id' | 'name'>, world: MockTransport | null = null): MockComputer {
    const full: ComputerView = {
      online: true,
      access: 'allowed',
      lets_you: 'allowed',
      fingerprint: fingerprintOf(view.machine_id),
      version: '0.8.6',
      api: 2,
      first_seen: fx.NOW - 86_400_000,
      last_seen: Date.now(),
      workspaces: [],
      ...view,
    };
    if (world && !view.workspaces && full.lets_you === 'allowed') full.workspaces = world.workspaces.map((w) => ({ id: w.id, name: w.name, folder: w.folder }));
    const computer: MockComputer = { view: full, world, link: null };
    this.computers.set(full.machine_id, computer);
    this.emitComputers();
    return computer;
  }

  /** A computer changes (comes online, goes, lets this one in or not): the `computers` event says so. */
  setComputer(machine: MachineId, change: Partial<ComputerView>): void {
    const computer = this.computers.get(machine);
    if (!computer) return;
    computer.view = { ...computer.view, ...change };
    if (computer.view.lets_you !== 'allowed' || !computer.view.online) computer.view.workspaces = change.workspaces ?? [];
    else if (!change.workspaces && computer.world) computer.view.workspaces = computer.world.workspaces.map((w) => ({ id: w.id, name: w.name, folder: w.folder }));
    this.emitComputers();
  }

  /**
   * The link to a computer ends (it went offline, blocked this one, its daemon stopped): what was subscribed,
   * attached and opened there is gone, and the app gets the `via` event with the reason.
   */
  endLink(machine: MachineId, reason: string): void {
    const computer = this.computers.get(machine);
    if (!computer?.link) return;
    this.dropLink(computer);
    this.later(() => this.emitEvent({ event: 'via', data: { machine, reason }, via: machine } as unknown as Event));
  }

  private dropLink(computer: MockComputer): void {
    computer.link?.();
    computer.link = null;
    computer.world?.forgetClient();
  }

  /** The connection that used this world is gone: its subscriptions and attachments with it. */
  forgetClient(): void {
    this.topics.clear();
    this.attached.clear();
    for (const open of this.docs.values()) open.host.close('app');
  }

  private computerViews(): ComputerView[] {
    return [...this.computers.values()].map((c) => structuredClone(c.view));
  }

  private emitComputers(): void {
    const data = { computers: this.computerViews(), online: this.computersOnline, ...(this.computersError ? { error: this.computersError } : {}) };
    this.emit({ event: 'computers', data });
  }

  /** A request with `via`: refused as the daemon refuses it, or run by that computer's world over the link. */
  private viaRequest<O extends OpName>(machine: MachineId, op: O, params: Params<O>): Promise<Result<O>> {
    return new Promise((resolve, reject) => {
      this.later(() => {
        const computer = this.computers.get(machine);
        const name = computer?.view.name ?? machine.slice(0, 8);
        if (!computer || !computer.world) return reject(new TransportError('unavailable', `${name} is not a computer of your account that this computer knows`));
        if (!computer.view.online) return reject(new TransportError('unavailable', `${name} is not online now`));
        const refused = refusalOf(computer.view.lets_you ?? 'allowed', name, this.selfName);
        if (refused) return reject(new TransportError('forbidden', refused));
        if (NOT_VIA.has(op)) return reject(new TransportError('forbidden', `${op} is not done from another computer`));
        const world = computer.world;
        if (!computer.link) computer.link = world.onEvent((event) => this.emitEvent({ ...event, via: machine } as unknown as Event));
        world.request(op, params).then((result) => {
          // As the daemon: the account's other computers are told when its workspaces change.
          if (op === 'workspace.remove' || op === 'workspace.create') this.setComputer(machine, {});
          resolve(result);
        }, reject);
      });
    });
  }

  /**
   * dev:mock: a Linux server of the account with a workspace, a second computer that is in the same workspace (the
   * hosted page's home lists it once, with both), an old Mac offline, a new one waiting.
   */
  private addDemoComputers(): void {
    const infra = { id: 'ws_TGludXhTZXJ2ZXJJbmZyYTE', name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true };
    const world = (id: MachineId, name: string, folder: string): MockTransport =>
      new MockTransport({ live: true, latencyMs: this.options.latencyMs ?? 0, computer: { id, name, workspaces: [{ ...infra, folder, owner: id.startsWith('b') }] } });
    this.addComputer({ machine_id: 'b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0', name: 'ian-server' }, world('b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0', 'ian-server', '/srv/infra'));
    this.addComputer({ machine_id: 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0', name: 'ian-studio' }, world('e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0', 'ian-studio', '/Users/ian/src/infra'));
    this.addComputer({ machine_id: 'd0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0', name: 'old-mac', online: false, version: undefined, api: undefined, lets_you: undefined, last_seen: fx.NOW - 3 * 3_600_000 });
    this.addComputer({ machine_id: 'cafe0000cafe0000cafe0000cafe0000', name: 'new-mini', access: 'waiting', lets_you: 'waiting', first_seen: Date.now() });
  }

  // ---- the world moving -------------------------------------------------------------------------------------

  /** One step: working sessions print a line; now and then a status changes. */
  tick(): void {
    for (const list of Object.values(this.sessions)) {
      for (const s of list) {
        const term = this.terminals.get(s.id);
        if (!term) continue;
        term.ticks++;
        if (s.status === 'working') {
          this.write(s, enc(WORKING_LINES[term.ticks % WORKING_LINES.length] as string));
          if (s.machine !== this.self && term.ticks % 14 === 0) this.setStatus(s, 'idle');
        } else if (s.status === 'idle' && s.machine !== this.self && s.kind === 'claude' && term.ticks % 23 === 0) {
          this.setStatus(s, 'working');
        } else if (s.status === 'starting' && term.ticks % 9 === 0) {
          this.write(s, enc('\n Do you trust the files in this folder?\n ❯ 1. Yes, proceed\n   2. No, exit\n'));
        }
      }
    }
  }

  /** The daemon restarts: the connection drops and comes back after `ms`. */
  simulateRestart(ms = 1500): void {
    this.setConnection({ state: 'disconnected', retry_in_ms: ms, message: 'the daemon closed the connection' });
    this.attached.clear();
    // The links to other computers belonged to the connection that closed (no `via` event: the app saw it close).
    for (const computer of this.computers.values()) if (computer.link) this.dropLink(computer);
    // A daemon that restarts has saved its documents and loads them again on the next open, with new ids.
    for (const open of this.docs.values()) {
      this.files[open.path] = open.host.text();
      for (const mate of open.teammates) mate.leave();
      open.host.destroy();
    }
    this.docs.clear();
    setTimeout(() => this.setConnection({ state: 'connected' }), ms);
  }

  close(): void {
    for (const computer of this.computers.values()) {
      computer.link?.();
      computer.link = null;
      computer.world?.close();
    }
    for (const timer of this.timers) clearInterval(timer);
    this.timers = [];
    for (const open of this.docs.values()) {
      for (const mate of open.teammates) mate.leave();
      open.host.destroy();
    }
    this.docs.clear();
  }

  private newTerminal(s: SessionInfo): Terminal {
    const term: Terminal = { chunks: [], base: 0, end: 0, cols: 100, rows: 30, line: '', ticks: 0 };
    const intro =
      s.kind === 'shell'
        ? `${this.prompt(s)}`
        : `\x1b[38;5;180m╭────────────────────────────────────────────╮\x1b[0m\n` +
          `\x1b[38;5;180m│\x1b[0m ${`${AGENT_NAME[s.agent ?? 'claude']} (mock)`.padEnd(18)} · ${s.folder.padEnd(22)}\x1b[38;5;180m│\x1b[0m\n` +
          `\x1b[38;5;180m╰────────────────────────────────────────────╯\x1b[0m\n\n` +
          (s.status === 'waiting'
            ? '⏺ Bash(git push origin smurg/feature-pay)\n\n \x1b[1mDo you want to proceed?\x1b[0m\n ❯ 1. Yes\n   2. No, and tell Claude what to do differently\n'
            : s.status === 'exited'
              ? '⏺ Done.\n\n\x1b[2m[session ended]\x1b[0m\n'
              : s.status === 'starting'
                ? ''
                : `\x1b[2m${s.title ?? 'Ready.'}\x1b[0m\n\n> `);
    this.append(term, enc(intro));
    return term;
  }

  private prompt(s: SessionInfo): string {
    const host = this.machineName(s.machine);
    return `\x1b[38;5;108mian@${host}\x1b[0m:\x1b[38;5;110m~/src/${s.folder}\x1b[0m$ `;
  }

  private machineName(id: MachineId): string {
    for (const m of this.roster) for (const machine of m.machines) if (machine.machine_id === id) return machine.name;
    return 'machine';
  }

  private append(term: Terminal, bytes: Uint8Array): number {
    const offset = term.end;
    term.chunks.push(bytes);
    term.end += bytes.length;
    while (term.end - term.base > TAIL_KEEP && term.chunks.length > 1) term.base += (term.chunks.shift() as Uint8Array).length;
    return offset;
  }

  private bytesFrom(term: Terminal, from: number): Uint8Array {
    const out = new Uint8Array(term.end - from);
    let pos = term.base;
    let written = 0;
    for (const chunk of term.chunks) {
      const start = Math.max(0, from - pos);
      if (start < chunk.length) {
        out.set(chunk.subarray(start), written);
        written += chunk.length - start;
      }
      pos += chunk.length;
    }
    return out;
  }

  write(s: SessionInfo, bytes: Uint8Array): void {
    const term = this.terminals.get(s.id);
    if (!term) return;
    const offset = this.append(term, bytes);
    if (this.attached.has(s.id)) {
      this.emit({ event: 'output', data: { workspace: this.wsId(), machine: s.machine, session: s.id, offset, data: toBase64(bytes) } });
    }
  }

  setStatus(s: SessionInfo, status: SessionInfo['status']): void {
    s.status = status;
    this.emitSessions(s.machine);
  }

  // ---- events --------------------------------------------------------------------------------------------

  private emit(event: Event): void {
    // As the daemon: `doc` events go to the connection that opened the document, subscribed or not.
    if (event.event !== 'doc' && !this.topics.has(event.event as Topic)) return;
    if (this.connection().state !== 'connected') return;
    this.later(() => this.emitEvent(event));
  }

  private emitFiles(machine: MachineId, paths: string[]): void {
    this.emit({ event: 'files', data: { workspace: this.wsId(), machine, worktree: null, paths } });
  }

  private docKey(machine: MachineId, path: string): string {
    return `${machine}|${path}`;
  }

  /** The machine's document of a text file, made on first use with the file's content. */
  private docFor(machine: MachineId, path: string): OpenDoc {
    const key = this.docKey(machine, path);
    const existing = this.docs.get(key);
    if (existing) return existing;
    const text = this.files[path];
    if (text === undefined) throw new TransportError(path in this.bytes ? 'bad_request' : 'not_found', path in this.bytes ? 'not a text file' : 'no such file');
    const host = new DocHost({
      text,
      onSave: (saved) => {
        this.files[path] = saved;
        this.emitFiles(machine, [path]);
      },
    });
    const open: OpenDoc = { host, machine, path, teammates: [] };
    this.docs.set(key, open);
    if (this.options.live && machine === this.self) {
      for (const mate of TEAMMATES[path] ?? []) open.teammates.push(new MockTeammate({ ...mate, host }));
    }
    return open;
  }

  private dropDocs(machine: MachineId, under: string): void {
    for (const [key, open] of this.docs) {
      if (open.machine !== machine || !(open.path === under || open.path.startsWith(`${under}/`))) continue;
      open.host.closeAll();
      for (const mate of open.teammates) mate.leave();
      open.host.destroy();
      this.docs.delete(key);
    }
  }

  private docOp(op: OpName, params: Record<string, unknown>): unknown {
    const m = this.reachable(params['machine'] as string | null);
    const file = params['file'] as FileRef;
    const writable = this.canWrite(m);
    const open = op === 'doc.open' ? this.docFor(m.id, file.path) : this.docs.get(this.docKey(m.id, file.path));
    if (!open) throw new TransportError('bad_request', 'the document is not open');
    const host = open.host;
    switch (op) {
      case 'doc.open':
        return host.open('app', { deliver: (kind, data) => this.emit({ event: 'doc', data: { workspace: this.wsId(), machine: m.id, file: { worktree: file.worktree ?? null, path: file.path }, kind: kind as 'update', data: toBase64(data) } }) }, writable);
      case 'doc.sync':
        return host.sync('app', String(params['message']), writable);
      case 'doc.update':
        host.update('app', String(params['update']), writable);
        return {};
      case 'doc.awareness':
        host.awarenessUpdate('app', String(params['update']));
        return {};
      case 'doc.close':
        host.close('app');
        return {};
      default:
        throw new TransportError('unknown_op', op);
    }
  }

  private canWrite(m: { mine: boolean; role: string | null }): boolean {
    return m.mine || m.role === 'editor' || m.role === 'agent';
  }

  private fileOp(op: OpName, params: Record<string, unknown>): unknown {
    const m = this.reachable(params['machine'] as string | null);
    if (!this.canWrite(m)) throw new TransportError('forbidden', 'changing files there needs the editor role');
    const exists = (path: string): boolean => path in this.files || path in this.bytes || this.dirs.has(path) || fx.fileEntries(this.files, this.bytes, this.dirs).some((e) => e.path === path);
    const check = (path: string): string => {
      if (!path || path.startsWith('/') || path.split('/').some((part) => part === '' || part === '.' || part === '..' || part === '.git')) throw new TransportError('bad_request', 'not a path inside the folder');
      return path;
    };
    const under = (path: string, prefix: string): boolean => path === prefix || path.startsWith(`${prefix}/`);
    switch (op) {
      case 'files.create': {
        const path = check((params['file'] as FileRef).path);
        if (exists(path)) throw new TransportError('conflict', `${path} exists`);
        if (params['dir']) this.dirs.add(path);
        else this.files[path] = '';
        this.emitFiles(m.id, [path]);
        return {};
      }
      case 'files.write': {
        const path = check((params['file'] as FileRef).path);
        const text = new TextDecoder().decode(fromBase64(String(params['data'])));
        this.simulateDiskChange(m.id, path, text);
        return { modified: Date.now() };
      }
      case 'files.rename': {
        const from = check((params['from'] as FileRef).path);
        const to = check(String(params['to']));
        if (!exists(from)) throw new TransportError('not_found', `no ${from}`);
        if (exists(to)) throw new TransportError('conflict', `${to} exists`);
        this.dropDocs(m.id, from);
        const move = <T>(record: Record<string, T>): void => {
          for (const path of Object.keys(record)) {
            if (!under(path, from)) continue;
            record[to + path.slice(from.length)] = record[path] as T;
            delete record[path];
          }
        };
        move(this.files);
        move(this.bytes);
        for (const dir of [...this.dirs]) {
          if (!under(dir, from)) continue;
          this.dirs.delete(dir);
          this.dirs.add(to + dir.slice(from.length));
        }
        if (!(to in this.files) && !(to in this.bytes) && ![...this.dirs].some((d) => under(d, to)) && !Object.keys(this.files).some((p) => under(p, to))) this.dirs.add(to);
        this.emitFiles(m.id, [from, to]);
        return {};
      }
      case 'files.delete': {
        const path = check((params['file'] as FileRef).path);
        if (!exists(path)) throw new TransportError('not_found', `no ${path}`);
        this.dropDocs(m.id, path);
        for (const record of [this.files, this.bytes] as Record<string, unknown>[]) for (const p of Object.keys(record)) if (under(p, path)) delete record[p];
        for (const dir of [...this.dirs]) if (under(dir, path)) this.dirs.delete(dir);
        this.emitFiles(m.id, [path]);
        return {};
      }
      default:
        throw new TransportError('unknown_op', op);
    }
  }

  private emitSessions(machine: MachineId): void {
    this.emit({ event: 'sessions', data: { workspace: this.wsId(), machine, sessions: [...(this.sessions[machine] ?? [])].map((s) => ({ ...s })) } });
  }

  private emitInbox(): void {
    this.emit({ event: 'inbox', data: { workspace: this.wsId(), items: this.inbox.map(fx.previewItem) } });
  }

  private emitRoster(): void {
    this.rosterVersion += 1;
    this.emit({ event: 'roster', data: { workspace: this.wsId(), ...this.membersResult() } });
  }

  /** The `members` answer, as the daemon gives it (also after `member.remove`, `machine.remove` and `machine.forgive`). */
  private membersResult(): MembersResult {
    if (this.options.older) {
      // smurg 0.8.3 sends neither the default grant nor which members follow it: each member's grant is filled, and
      // a member without one of their own has that smurg's built-in viewer, ask.
      const members = this.roster.map(({ grant_is_default: followsDefault, ...m }) =>
        structuredClone({ ...m, grant: m.you ? null : followsDefault || !m.grant ? { ...fx.CLOSED } : m.grant }),
      );
      return { roster_version: this.rosterVersion, members, removed_machines: structuredClone(this.removedKeys), invites_revoked: null } as unknown as MembersResult;
    }
    return { roster_version: this.rosterVersion, members: structuredClone(this.roster), removed_machines: structuredClone(this.removedKeys), invites_revoked: null, default_grant: { ...this.defaultGrant } };
  }

  /** As the daemon: a removed machine key is remembered with its name, its member and when. */
  private rememberRemoved(id: MachineId, name: string, member: MemberView): void {
    const at = this.removedKeys.findIndex((k) => k.machine_id === id);
    if (at >= 0) this.removedKeys.splice(at, 1);
    this.removedKeys.unshift({ machine_id: id, name, user_id: member.user_id, member_name: member.name, email: member.email, removed_at: Date.now() });
  }

  private later(run: () => void): void {
    const ms = this.options.latencyMs ?? 0;
    if (ms > 0) setTimeout(run, ms);
    else queueMicrotask(run);
  }

  // ---- requests ------------------------------------------------------------------------------------------

  request<O extends OpName>(op: O, params: Params<O>, options?: RequestOptions): Promise<Result<O>> {
    // A daemon without the computers of one account (api below 2) does not know `via` and runs the request itself.
    const via = this.options.older || this.options.api1 ? undefined : options?.via;
    this.log.push({ op, params: structuredClone(params), ...(via ? { via } : {}) });
    if (via !== undefined && this.connection().state === 'connected') return this.viaRequest(via, op, params);
    return new Promise((resolve, reject) => {
      if (this.connection().state !== 'connected') {
        reject(new TransportError('unavailable', 'not connected to the smurg daemon'));
        return;
      }
      this.later(() => {
        try {
          resolve(this.handle(op, params) as Result<O>);
        } catch (error) {
          reject(error instanceof TransportError ? error : new TransportError('internal', String(error)));
        }
      });
    });
  }

  private me(): MemberView {
    return this.roster.find((m) => m.you) as MemberView;
  }

  private machine(id: MachineId | null | undefined): { id: MachineId; online: boolean; mine: boolean; role: string | null } {
    const machineId = id ?? this.self;
    for (const member of this.roster) {
      for (const m of member.machines) {
        if (m.machine_id !== machineId) continue;
        const mine = m.this_machine;
        const role = mine ? 'agent' : (m.grants_for_you?.grant.role ?? null);
        return { id: machineId, online: m.online, mine, role };
      }
    }
    throw new TransportError('not_found', `no machine ${machineId}`);
  }

  private reachable(id: MachineId | null | undefined): ReturnType<MockTransport['machine']> {
    const m = this.machine(id);
    if (!m.online) throw new TransportError('unavailable', 'that machine is offline');
    return m;
  }

  private findSession(id: string): SessionInfo {
    for (const list of Object.values(this.sessions)) for (const s of list) if (s.id === id) return s;
    throw new TransportError('not_found', `no session ${id}`);
  }

  /** The machine-level problems `status` reports: a damaged grants.json while the default is still closed. */
  private machineProblems(): string[] {
    const closed = this.defaultGrant.role === fx.CLOSED.role && this.defaultGrant.mail === fx.CLOSED.mail;
    return this.grantsDamaged && closed ? [...fx.DEMO_MACHINE_PROBLEMS] : [];
  }

  private newId(prefix: string): string {
    return `${prefix}_${(this.seq++).toString(16).padStart(16, '0')}`;
  }

  private handle(op: OpName, p: unknown): unknown {
    const params = p as Record<string, unknown>;
    if (this.options.older) {
      // A daemon of smurg 0.8.3: no `api`, no default grant, no switches, no new ops, no "always" for a held task.
      if (op === 'status') {
        return { version: '0.8.3', protocol: 8, machine_id: this.self, machine_name: this.selfName, account: this.account, workspaces: this.workspaces, pid: 4242 };
      }
      if (op === 'grant.default' || op === 'settings.set' || op === 'join.start') throw new TransportError('bad_request', `unknown op ${op}`);
      if (op === 'grant.set' && params['reset']) throw new TransportError('bad_request', 'unknown field `reset`');
      if (op === 'inbox.answer' && params['answer'] === 'always' && this.inbox.find((i) => i.id === params['item'])?.item.kind === 'held_task') {
        throw new TransportError('bad_request', 'always is for held mail and machine joins');
      }
    }
    // As the daemon: with more than one workspace (a damaged one counts), a request that names none is refused.
    if (NEEDS_WORKSPACE.has(op) && params['workspace'] === undefined && this.workspaces.length > 1) {
      throw new TransportError('no_workspace', 'there are several workspaces: name one with --workspace');
    }
    switch (op) {
      case 'stop':
        // The daemon ends and is started again.
        this.stops++;
        setTimeout(() => this.simulateRestart(this.options.live ? 1500 : 10), 0);
        return {};
      case 'status': {
        const base = { version: this.daemonVersion, protocol: 8, machine_id: this.self, machine_name: this.selfName, account: this.account, workspaces: this.workspaces, pid: this.options.computer?.pid ?? 4242, ...(this.options.computer?.log ? { log: this.options.computer.log } : {}), default_grant: { ...this.defaultGrant }, auto_register: this.autoRegister, approve_messages: this.approveMessages, problems: this.machineProblems() };
        // smurg 0.8.4 and 0.8.5 have no computers of one account (the fields' defaults are read then).
        if (this.options.api1) return { ...base, api: 1, own_computers: 'allow', computers_online: false };
        const agents = this.hasAgents() ? { agents: [...this.agentsFound()], ...(this.defaultAgent ? { default_agent: this.defaultAgent } : {}) } : {};
        return { ...base, ...agents, api: this.options.api2 ? 2 : this.options.api3 ? API_TRANSCRIPT : this.options.api4 ? API_AGENTS : this.options.api5 ? API_SHARED : API_REMOVE, ...(this.hasShared() ? { share_conversations: this.shareConversations } : {}), own_computers: this.ownComputers, computers: this.computerViews(), computers_online: this.computersOnline, ...(this.joins.length > 0 ? { joins: this.joins } : {}), ...(this.computersError ? { computers_error: this.computersError } : {}) };
      }
      case 'workspace.list':
        return { workspaces: this.workspaces };
      case 'workspace.create': {
        const folder = String(params['folder'] ?? '');
        if (!folder.startsWith('/')) throw new TransportError('bad_request', 'the folder must be an absolute path');
        const ws: WorkspaceInfo = { ...fx.WORKSPACE, name: (params['name'] as string | null) || folder.split('/').pop() || 'workspace', folder };
        this.workspaces = [ws];
        return { workspace: ws };
      }
      case 'join.start': {
        // The hosted page: a code, a workspace id or a link; the owner is asked (the mock never answers).
        const what = String(params['link'] ?? '').trim();
        if (!/^[A-Za-z0-9]{4}-?[A-Za-z0-9]{4}$/.test(what) && !/ws_[A-Za-z0-9_-]{22}/.test(what)) throw new TransportError('invalid_invite', 'no workspace has this code');
        const id = /ws_[A-Za-z0-9_-]{22}/.exec(what)?.[0] ?? 'ws_Q29kZUpvaW5lZERlbW9Xb3Jr';
        if (!this.joins.some((j) => j.workspace === id)) this.joins = [...this.joins, { workspace: id, name: 'design-system', machine: 'mei-desktop', folder: '', since: Date.now(), waiting: true }];
        return { joined: false };
      }
      case 'join': {
        const link = String(params['link'] ?? '');
        if (!/^https:\/\/[^/]+\/join\/ws_[A-Za-z0-9_-]{22}#k=[^&]+&s=.+$/.test(link)) throw new TransportError('invalid_invite', 'this is not a smurg invite link');
        const folder = String(params['folder'] ?? '');
        if (!folder.startsWith('/')) throw new TransportError('bad_request', 'the folder must be an absolute path');
        const ws: WorkspaceInfo = { ...fx.WORKSPACE, folder, owner: false };
        this.workspaces = [ws];
        return { workspace: ws };
      }
      case 'members':
        return this.membersResult();
      case 'grant.set': {
        const member = this.roster.find((m) => m.user_id === params['member'] || m.name === params['member']);
        if (!member || member.you) throw new TransportError('not_found', 'no such member');
        if (params['reset'] && (params['role'] || params['mail'])) throw new TransportError('bad_request', '--reset cannot be combined with --role or --mail');
        // As the daemon: a reset follows the machine's default again; a partial set fills the other field from the
        // member's effective grant (their own, or the default).
        const grant: Grant = params['reset'] ? { ...this.defaultGrant } : { ...(member.grant ?? this.defaultGrant) };
        if (params['role']) grant.role = params['role'] as Role;
        if (params['mail']) grant.mail = params['mail'] as MailPolicy;
        member.grant = grant;
        member.grant_is_default = Boolean(params['reset']);
        this.emitRoster();
        return { user_id: member.user_id, grant };
      }
      case 'grant.default': {
        // Before 0.9.3 the daemon refused agent as the default.
        if (params['role'] === 'agent' && !this.hasShared()) throw new TransportError('bad_request', 'the default cannot be agent: typing into your terminals needs a grant per member (smurg grant <member> --role agent)');
        if (params['role']) this.defaultGrant.role = params['role'] as Role;
        if (params['mail']) this.defaultGrant.mail = params['mail'] as MailPolicy;
        if (params['role'] || params['mail']) {
          for (const m of this.roster) if (!m.you && m.grant_is_default) m.grant = { ...this.defaultGrant };
          this.emitRoster();
        }
        return { grant: { ...this.defaultGrant } };
      }
      case 'settings.set': {
        if (this.options.api1 && params['own_computers'] !== undefined) throw new TransportError('bad_request', 'unknown field `own_computers`');
        if (typeof params['auto_register'] === 'boolean') this.autoRegister = params['auto_register'];
        if (typeof params['approve_messages'] === 'boolean') this.approveMessages = params['approve_messages'];
        if (params['share_conversations'] !== undefined) {
          if (!this.hasShared()) throw new TransportError('bad_request', 'unknown field `share_conversations`');
          this.shareConversations = Boolean(params['share_conversations']);
        }
        if (params['default_agent_auto'] === true) this.defaultAgent = undefined;
        if (params['default_agent'] !== undefined) {
          if (!this.hasAgents()) throw new TransportError('bad_request', 'unknown field `default_agent`');
          if (!AGENTS.includes(params['default_agent'] as AgentKind)) throw new TransportError('bad_request', 'unknown agent');
          this.defaultAgent = params['default_agent'] as AgentKind;
        }
        const policy = params['own_computers'] as OwnPolicy | undefined;
        if (policy !== undefined && policy !== this.ownComputers) {
          this.ownComputers = policy;
          // As the daemon: what each other computer may do here follows the new setting (a blocked one stays blocked).
          for (const c of this.computers.values()) {
            if (c.view.access === 'blocked') continue;
            c.view.access = policy === 'off' ? 'off' : policy === 'allow' || c.view.access === 'allowed' ? 'allowed' : 'waiting';
          }
          this.emitComputers();
        }
        return { default_grant: { ...this.defaultGrant }, auto_register: this.autoRegister, approve_messages: this.approveMessages, ...(this.hasShared() ? { share_conversations: this.shareConversations } : {}), own_computers: this.ownComputers, ...(this.defaultAgent ? { default_agent: this.defaultAgent } : {}) };
      }
      case 'computer.allow':
      case 'computer.block': {
        if (this.options.api1) throw new TransportError('bad_request', `unknown op ${op}`);
        const computer = this.computers.get(String(params['machine']));
        if (!computer) throw new TransportError('not_found', `no computer ${String(params['machine'])} of your account has been seen here`);
        computer.view.access = op === 'computer.allow' ? 'allowed' : 'blocked';
        this.emitComputers();
        return { computers: this.computerViews() };
      }
      case 'computer.forget': {
        const machine = String(params['machine']);
        const computer = this.computers.get(machine);
        if (!computer) throw new TransportError('not_found', `no computer ${machine} of your account is on the list`);
        if (computer.view.online) throw new TransportError('bad_request', 'that computer is online: it would be on the list again at once');
        if (computer.view.access === 'blocked') throw new TransportError('bad_request', 'that computer is blocked');
        this.computers.delete(machine);
        this.emitComputers();
        return { computers: this.computerViews() };
      }
      case 'computer.leave': {
        if (this.options.api1) throw new TransportError('bad_request', `unknown op ${op}`);
        const computer = this.computers.get(String(params['machine']));
        if (computer?.link) this.dropLink(computer);
        return {};
      }
      case 'invite.create': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine can invite');
        const secret = this.newId('s').slice(2);
        const invite: InviteView = {
          invite_id: secret.padEnd(32, '0'),
          created_at: Date.now(),
          expires_at: Date.now() + ((params['days'] as number | null) ?? 7) * 86_400_000,
          uses_left: (params['uses'] as number | null) ?? 1,
          spent: false,
        };
        this.invites.unshift(invite);
        return {
          link: `https://relay.smurg.ai/join/${fx.WORKSPACE.id}#k=Zm9vYmFyZmluZ2VycHJpbnQ&s=${secret}`,
          app_link: `smurg://relay.smurg.ai/join/${fx.WORKSPACE.id}#k=Zm9vYmFyZmluZ2VycHJpbnQ&s=${secret}`,
          invite_id: invite.invite_id,
          expires_at: invite.expires_at,
          uses: invite.uses_left,
        };
      }
      case 'invite.list':
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine keeps invites');
        return { invites: [...this.invites] };
      case 'invite.revoke': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine keeps invites');
        const before = this.invites.length;
        this.invites = this.invites.filter((i) => i.invite_id !== params['invite_id']);
        if (this.invites.length === before) throw new TransportError('not_found', 'no such invite');
        return {};
      }
      case 'member.remove': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine removes members');
        const member = this.roster.find((m) => m.user_id === params['member'] || m.name === params['member']);
        if (!member) throw new TransportError('not_found', 'no such member');
        if (member.you) throw new TransportError('bad_request', 'the owner cannot remove themselves');
        this.roster = this.roster.filter((m) => m !== member);
        for (const m of member.machines) this.rememberRemoved(m.machine_id, m.name, member);
        // As the daemon: every open invite is revoked with it, and the count is said.
        const revoked = this.invites.filter((i) => !i.spent).length;
        this.invites = [];
        this.emitRoster();
        return { ...this.membersResult(), invites_revoked: revoked };
      }
      case 'machine.remove': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine removes machines');
        const wanted = String(params['machine'] ?? '');
        const member = this.roster.find((m) => m.machines.some((x) => x.machine_id === wanted || x.name === wanted));
        if (!member) throw new TransportError('not_found', 'no such machine');
        if (member.machines.some((x) => (x.machine_id === wanted || x.name === wanted) && x.this_machine)) throw new TransportError('bad_request', 'this machine cannot be removed');
        for (const x of member.machines) if (x.machine_id === wanted || x.name === wanted) this.rememberRemoved(x.machine_id, x.name, member);
        member.machines = member.machines.filter((x) => x.machine_id !== wanted && x.name !== wanted);
        this.emitRoster();
        return this.membersResult();
      }
      case 'machine.forgive': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine forgives machines');
        const wanted = String(params['machine'] ?? '');
        const index = this.removedKeys.findIndex((k) => k.machine_id === wanted || k.name === wanted);
        if (index < 0) throw new TransportError('not_found', `no removed machine "${wanted}"`);
        this.removedKeys.splice(index, 1);
        this.emitRoster();
        return this.membersResult();
      }
      case 'inbox.list':
        return { items: this.inbox.map(fx.previewItem) };
      case 'inbox.show': {
        const item = this.inbox.find((i) => i.id === params['item']);
        if (!item) throw new TransportError('not_found', `no inbox item ${String(params['item'])}`);
        return { item: structuredClone(item) };
      }
      case 'inbox.answer':
        return this.answer(String(params['item']), String(params['answer']));
      case 'session.list': {
        const m = this.reachable(params['machine'] as string | null);
        return { machine: m.id, sessions: [...(this.sessions[m.id] ?? [])] };
      }
      case 'session.start': {
        const m = this.reachable(params['machine'] as string | null);
        if (m.role !== 'agent') throw new TransportError('forbidden', 'starting a session there needs the agent role');
        const kind = params['kind'] === 'shell' ? 'shell' : 'claude';
        // As the daemon: `agent` left out is the machine's default agent; an older daemon knows only Claude Code.
        const agent: AgentKind = kind === 'shell' || !this.hasAgents() ? 'claude' : ((params['agent'] as AgentKind | undefined) ?? this.defaultAgent ?? this.agentsFound()[0] ?? 'claude');
        if (kind === 'claude' && agent !== 'claude' && !this.agentsFound().includes(agent)) {
          throw new TransportError('not_found', `${AGENT_NAME[agent]} ("${AGENT_COMMAND[agent]}") was not found on this machine`);
        }
        const list = (this.sessions[m.id] ??= []);
        const base = kind === 'shell' ? 'shell' : AGENT_COMMAND[agent];
        const name = (params['name'] as string | null) || `${base}-${list.filter((s) => s.name.startsWith(base)).length + 1}`;
        if (list.some((s) => s.name === name)) throw new TransportError('conflict', `a session named ${name} exists`);
        const worktree = (params['worktree'] as string | null) ?? null;
        const s: SessionInfo = {
          id: this.newId('s'),
          name,
          machine: m.id,
          kind,
          status: kind === 'claude' ? 'starting' : 'idle',
          title: agent === 'claude' ? ((params['title'] as string | null) ?? null) : null,
          folder: worktree ?? 'checkout-app',
          branch: worktree ? `smurg/${worktree}` : 'main',
          created_at: Date.now(),
          cols: 80,
          rows: 24,
          ...(kind === 'claude' && agent !== 'claude' ? { agent } : {}),
        };
        list.push(s);
        this.terminals.set(s.id, this.newTerminal(s));
        this.emitSessions(m.id);
        if (kind === 'claude') {
          setTimeout(() => {
            this.write(s, enc(`\x1b[2m${s.title ?? 'Ready.'}\x1b[0m\n\n> `));
            this.setStatus(s, 'idle');
          }, this.options.live ? 1200 : 0);
        }
        return { session: s };
      }
      case 'session.attach': {
        this.reachable(params['machine'] as string | null);
        const s = this.findSession(String(params['session']));
        const term = this.terminals.get(s.id) as Terminal;
        this.attached.add(s.id);
        const have = params['have_offset'] as number | null | undefined;
        if (typeof have === 'number' && have >= term.base && have <= term.end) {
          return { session: s, data: { kind: 'tail', from_offset: have, data: toBase64(this.bytesFrom(term, have)) } };
        }
        const screen = new Uint8Array([...utf8('\x1b[H\x1b[2J'), ...this.bytesFrom(term, term.base)]);
        return { session: s, data: { kind: 'snapshot', screen: toBase64(screen), next_offset: term.end, cols: term.cols, rows: term.rows } };
      }
      case 'session.detach':
        this.attached.delete(String(params['session']));
        return {};
      case 'session.input': {
        const m = this.reachable(params['machine'] as string | null);
        if (m.role !== 'agent') throw new TransportError('forbidden', 'typing there needs the agent role');
        const s = this.findSession(String(params['session']));
        if (s.status === 'exited') throw new TransportError('conflict', 'the session has ended');
        this.typed(s, new TextDecoder().decode(fromBase64(String(params['data']))));
        return {};
      }
      case 'session.resize': {
        const s = this.findSession(String(params['session']));
        if (s.machine !== this.self) throw new TransportError('forbidden', 'only this machine resizes its sessions');
        const term = this.terminals.get(s.id) as Terminal;
        term.cols = Number(params['cols']);
        term.rows = Number(params['rows']);
        // The size leaves the machine in the `sessions` event (remote viewers scale to it).
        s.cols = term.cols;
        s.rows = term.rows;
        this.emitSessions(s.machine);
        return {};
      }
      case 'session.close': {
        const s = this.findSession(String(params['session']));
        const removes = this.hasRemove();
        if (s.machine !== this.self) {
          // As the daemon: forwarded to the machine, which needs the peer feature and checks the role there.
          if (!removes) throw new TransportError('forbidden', 'only sessions on this machine can be closed here');
          const m = this.reachable(s.machine);
          if (!this.machineFeatures(s.machine).includes('close_session')) throw new TransportError('unavailable', 'that machine runs an older smurg that cannot end or remove its sessions for another machine: update smurg there (smurg 0.9.5 or later)');
          if (m.role !== 'agent') throw new TransportError('forbidden', `ending or removing a session on ${this.machineName(s.machine)} needs the agent role there; you have ${m.role ?? 'viewer'}`);
        }
        const drop = (): void => {
          this.sessions[s.machine] = (this.sessions[s.machine] ?? []).filter((x) => x.id !== s.id);
          this.emitSessions(s.machine);
        };
        if (s.status === 'exited') {
          if (!removes) return {};
          drop();
          return { outcome: 'removed' };
        }
        if (s.external) {
          drop();
          return removes ? { outcome: 'left' } : {};
        }
        this.write(s, enc('\n\x1b[2m[session ended]\x1b[0m\n'));
        this.setStatus(s, 'exited');
        return removes ? { outcome: 'ended' } : {};
      }
      case 'workspace.remove': {
        if (!this.hasRemove()) throw new TransportError('bad_request', 'unknown op workspace.remove');
        const id = String(params['workspace']);
        if (this.joins.some((j) => j.workspace === id)) {
          this.joins = this.joins.filter((j) => j.workspace !== id);
          return { workspace: id, name: 'design-system', folder: '', machine: this.self, roster: 'left', told: 0, not_told: 0 };
        }
        const ws = this.workspaces.find((w) => w.id === id);
        if (!ws) throw new TransportError('no_workspace', `no workspace ${id}`);
        const here = this.sessions[this.self] ?? [];
        const running = here.filter((x) => x.status !== 'exited' && !x.external).map((x) => x.name).sort();
        if (running.length > 0 && !params['force']) throw new TransportError('conflict', `sessions smurg started still run in this workspace: ${running.join(', ')}. Removing it ends them: run it again with --yes (the page asks first)`);
        const ended = running;
        const left = here.filter((x) => x.status !== 'exited' && x.external).map((x) => x.name).sort();
        this.workspaces = this.workspaces.filter((w) => w.id !== id);
        const others = this.roster.flatMap((m) => m.machines).filter((m) => !m.this_machine);
        const roster = ws.damaged ? 'damaged' : ws.gone ? 'was_out' : ws.owner ? 'ended' : 'left';
        const told = roster === 'ended' ? others.filter((m) => m.online).length : 0;
        const notTold = roster === 'ended' ? others.length - told : 0;
        if (this.workspaces.length === 0) {
          this.sessions = { [this.self]: [] };
          this.roster = this.roster.filter((m) => m.you).map((m) => ({ ...m, machines: m.machines.filter((x) => x.this_machine) }));
        }
        return { workspace: id, name: ws.name, folder: ws.folder, machine: this.self, roster, told, not_told: notTold, ended_sessions: ended, left_sessions: left };
      }
      case 'session.transcript':
      case 'session.prompt':
      case 'session.prompt.drop':
        return this.conversationOp(op, params);
      case 'agents':
        return { agents: [] };
      case 'mail.list': {
        const session = params['session'] as string | null | undefined;
        if (!session) return { messages: [...this.mail] };
        const s = this.findSession(session);
        const address = `${this.machineName(s.machine)}/${s.name}`;
        return { messages: this.mail.filter((m) => m.mail.from === address || m.mail.to === address) };
      }
      case 'mail.reply': {
        const original = this.mail.find((m) => m.mail.id === params['id']);
        if (!original) throw new TransportError('not_found', 'no such mail');
        const reply: MailView = {
          mail: {
            ...original.mail,
            id: this.newId('m'),
            from: `@${this.me().name}`,
            from_user: this.me().user_id,
            to: original.mail.from,
            kind: 'reply',
            subject: original.mail.subject.startsWith('Re: ') ? original.mail.subject : `Re: ${original.mail.subject}`,
            body: String(params['body'] ?? ''),
            reply_to: original.mail.id,
            thread: original.mail.thread ?? original.mail.id,
            created_at: Date.now(),
          },
          from_member: this.me().name,
          from_email: this.me().email,
          from_own: true,
          read: false,
          held: false,
          reply_command: '',
        };
        this.mail.push(reply);
        this.emit({ event: 'mail', data: { workspace: this.wsId(), session: null, mail: reply } });
        // A reply to mail addressed to the person clears its inbox item (as the daemon does).
        const before = this.inbox.length;
        this.inbox = this.inbox.filter((i) => !(i.item.kind === 'person_mail' && i.item.mail.id === original.mail.id));
        if (this.inbox.length !== before) this.emitInbox();
        return { mail: reply.mail, queued: false };
      }
      case 'mail.send':
      case 'mail.check':
        throw new TransportError('forbidden', 'the app does not write mail for agents');
      case 'task.list':
        return { tasks: [...this.tasks].sort((a, b) => b.created_at - a.created_at) };
      case 'task.show': {
        const task = this.tasks.find((t) => t.id === params['id']);
        if (!task) throw new TransportError('not_found', 'no such task');
        return { task };
      }
      case 'worktree.list': {
        const m = this.reachable(params['machine'] as string | null);
        return { worktrees: this.worktrees[m.id] ?? [] };
      }
      case 'worktree.create': {
        const m = this.reachable(params['machine'] as string | null);
        if (m.role !== 'agent') throw new TransportError('forbidden', 'creating a worktree there needs the agent role');
        const name = String(params['name'] ?? '');
        if (!/^[a-z0-9][a-z0-9._-]{0,62}$/i.test(name)) throw new TransportError('bad_request', 'a worktree name is letters, digits, dot, dash and underscore');
        const list = (this.worktrees[m.id] ??= []);
        if (list.some((w) => w.name === name)) throw new TransportError('conflict', 'that worktree exists');
        const worktree = { name, branch: `smurg/${name}`, dirty: false, main: false };
        list.push(worktree);
        return { worktree };
      }
      case 'worktree.remove': {
        const m = this.reachable(params['machine'] as string | null);
        if (!m.mine) throw new TransportError('forbidden', 'only the owner removes worktrees');
        const list = this.worktrees[m.id] ?? [];
        const w = list.find((x) => x.name === params['name']);
        if (!w || w.main) throw new TransportError('not_found', 'no such worktree');
        if (w.dirty && !params['force']) throw new TransportError('conflict', 'the worktree has uncommitted changes');
        this.worktrees[m.id] = list.filter((x) => x !== w);
        return {};
      }
      case 'files.list': {
        const m = this.reachable(params['machine'] as string | null);
        if (m.id !== this.self && m.id !== fx.M.mei && m.id !== fx.M.ravi) return { entries: [] };
        const dir = ((params['dir'] as { path?: string } | undefined)?.path ?? '').replace(/\/$/, '');
        const all = fx.fileEntries(this.files, this.bytes, this.dirs);
        const entries: FileEntry[] = all.filter((e) => {
          if (dir && !e.path.startsWith(`${dir}/`)) return false;
          const rest = dir ? e.path.slice(dir.length + 1) : e.path;
          return params['recursive'] ? rest.length > 0 : rest.length > 0 && !rest.includes('/');
        });
        return { entries };
      }
      case 'files.read': {
        this.reachable(params['machine'] as string | null);
        const path = (params['file'] as { path: string }).path;
        const bytes = this.bytes[path];
        if (bytes) return { data: toBase64(bytes), modified: fx.NOW, binary: bytes.includes(0) };
        const text = this.files[path];
        if (text === undefined) throw new TransportError('not_found', 'no such file');
        return { data: toBase64(utf8(text)), modified: fx.NOW - 3_600_000, binary: false };
      }
      case 'files.create':
      case 'files.write':
      case 'files.rename':
      case 'files.delete':
        return this.fileOp(op, params);
      case 'doc.open':
      case 'doc.sync':
      case 'doc.update':
      case 'doc.awareness':
      case 'doc.close':
        return this.docOp(op, params);
      case 'subscribe':
        if ((this.options.older || this.options.api1) && ((params['topics'] as Topic[] | undefined) ?? []).includes('computers')) throw new TransportError('bad_request', 'unknown variant `computers`');
        for (const topic of (params['topics'] as Topic[] | undefined) ?? []) this.topics.add(topic);
        return {};
      case 'login.start':
        this.loginPending = true;
        return { user_code: 'KQXW-8371', verification_uri: 'https://relay.smurg.ai/device', expires_in: 600 };
      case 'login.wait':
        if (!this.loginPending) throw new TransportError('bad_request', 'no login was started');
        this.loginPending = false;
        this.account = { ...fx.ME };
        return { account: this.account };
      case 'login.cancel':
        this.loginPending = false;
        return {};
      case 'login.dev':
        this.account = { user_id: `u_${String(params['name']).toLowerCase()}`, name: String(params['name']), email: String(params['email']), relay: String(params['relay'] ?? 'http://127.0.0.1:8787') };
        return { account: this.account };
      case 'login.logout':
        this.account = null;
        return {};
      default:
        throw new TransportError('unknown_op', `the mock daemon does not implement ${op}`);
    }
  }

  /** The daemon has other agents than Claude Code (`api` 4). */
  private hasAgents(): boolean {
    return !this.options.older && !this.options.api1 && !this.options.api2 && !this.options.api3;
  }

  /** The agents whose command the daemon finds. */
  private agentsFound(): readonly AgentKind[] {
    return this.options.agents ?? AGENTS;
  }

  /** The conversation of a registered session on this machine (made empty for one a test added). */
  conversationOf(sessionId: string): MockConversation {
    const s = this.findSession(sessionId);
    if (!s.external) throw new TransportError('bad_request', `${s.name} is not a registered session`);
    let c = this.conversations.get(s.id);
    if (!c) {
      c = { id: 'c_1', lines: [], prompts: [], nextPrompt: 1, listens: true };
      this.conversations.set(s.id, c);
    }
    return c;
  }

  /** Hands every waiting prompt of a session to it, and it answers each (dev:mock does it after PROMPT_HANDOVER_MS). */
  deliverPrompts(sessionId: string): void {
    const c = this.conversations.get(sessionId);
    if (!c) return;
    const now = Date.now();
    for (const p of c.prompts) {
      if (p.delivered_ms != null) continue;
      p.delivered_ms = now;
      c.lines?.push({ kind: 'assistant', text: `(mock) On it: ${p.text.split('\n')[0]?.slice(0, 80) ?? ''}`, time: new Date(now).toISOString() });
      c.lines?.push({ kind: 'tool_use', tool: 'Bash', text: 'pnpm test cart -- --run', time: new Date(now + 1).toISOString() });
      c.lines?.push({ kind: 'tool_result', text: '✓ 12 tests passed', time: new Date(now + 2).toISOString() });
      c.lines?.push({ kind: 'assistant', text: '(mock) Done.', time: new Date(now + 3).toISOString() });
    }
  }

  /** The daemon removes sessions on other machines and workspaces (`api` 6). */
  private hasRemove(): boolean {
    return this.hasShared() && !this.options.api5;
  }

  /** The peer features a machine's hello named (from the roster's machine view). */
  private machineFeatures(id: MachineId): readonly string[] {
    for (const member of this.roster) for (const m of member.machines) if (m.machine_id === id) return m.features ?? [];
    return [];
  }

  /** The daemon has `share_conversations` and serves conversations to other computers (`api` 5). */
  private hasShared(): boolean {
    return !(this.options.older || this.options.api1 || this.options.api2 || this.options.api3 || this.options.api4);
  }

  /**
   * As the daemon (DESIGN.md section 7a): a conversation op that names another machine goes there, which decides by
   * what its hello to this one says (`grants_for_you`): whether it serves conversations at all, and the role.
   * Returns the writer a prompt there is stored under (undefined: the computer's owner) and whether it is one of
   * this person's own computers.
   */
  private conversationAt(op: OpName, params: Record<string, unknown>, s: SessionInfo): { from?: PromptAuthor; own: boolean } {
    const machine = params['machine'] as MachineId | undefined;
    if (machine === undefined || machine === this.self) {
      if (s.machine !== this.self) throw new TransportError('not_found', `no session ${s.id} on this machine`);
      return { own: true };
    }
    if (!this.hasShared()) throw new TransportError('bad_request', 'unknown field `machine`');
    if (s.machine !== machine) throw new TransportError('not_found', `no session ${s.id} there`);
    const found = this.roster.flatMap((m) => m.machines.map((x) => ({ member: m, machine: x }))).find((x) => x.machine.machine_id === machine);
    if (!found) throw new TransportError('not_found', `no machine ${machine} in this workspace`);
    if (!found.machine.online) throw new TransportError('unavailable', `${found.machine.name} is offline`);
    const view = found.machine.grants_for_you;
    if (!view || view.conversations === undefined || view.conversations === null) {
      throw new TransportError('unavailable', 'that machine runs an older smurg that does not show its agents\' conversations to other members: update smurg there (smurg 0.9.3 or later)');
    }
    if (view.own) return { own: true };
    const name = found.machine.name;
    if (!view.conversations) throw new TransportError('forbidden', `the owner of ${name} does not share the conversations of its agents with other members (the setting share_conversations is off there; smurg settings --share-conversations on opens it)`);
    const you = this.roster.find((m) => m.you);
    if (op === 'session.prompt' && view.grant.role !== 'agent') {
      throw new TransportError('forbidden', `writing a prompt to an agent on ${name} needs the agent role there; you have ${view.grant.role}. The owner of ${name} can allow it with: smurg grant ${you?.name ?? '<member>'} --role agent`);
    }
    return { from: { user_id: you?.user_id ?? 'u_you', name: you?.name ?? 'you' }, own: false };
  }

  private conversationOp(op: OpName, params: Record<string, unknown>): unknown {
    if (this.options.older || this.options.api1 || this.options.api2) throw new TransportError('unknown_op', `unknown op ${op}`);
    const sessionId = String(params['session']);
    const at = this.conversationAt(op, params, this.findSession(sessionId));
    const c = this.conversationOf(sessionId);
    const prompts = (): AppPrompt[] => c.prompts.map((p) => ({ ...p }));
    if (op === 'session.prompt') {
      const text = String(params['text'] ?? '');
      if (text.trim() === '') throw new TransportError('bad_request', 'the prompt is empty');
      if (utf8(text).length > PROMPT_MAX_BYTES) throw new TransportError('too_large', `a prompt is at most ${PROMPT_MAX_BYTES} bytes`);
      if (c.prompts.filter((p) => p.delivered_ms == null).length >= PROMPTS_WAITING_MAX) {
        throw new TransportError('conflict', `${PROMPTS_WAITING_MAX} prompts wait for this session already; take one back or wait until it took them`);
      }
      c.prompts.push({ id: c.nextPrompt++, text, at_ms: Date.now(), ...(at.from ? { from: at.from } : {}) });
      while (c.prompts.length > PROMPTS_KEEP) c.prompts.shift();
      // dev:mock: one that listens takes it soon; one that does not (a registered Antigravity) at the end of a turn.
      if (this.options.live && c.listens) setTimeout(() => this.deliverPrompts(sessionId), PROMPT_HANDOVER_MS);
      return { prompts: prompts(), listens: c.listens };
    }
    if (op === 'session.prompt.drop') {
      const id = Number(params['id']);
      const p = c.prompts.find((x) => x.id === id);
      if (!p) throw new TransportError('not_found', `no prompt ${id}`);
      if (p.delivered_ms != null) throw new TransportError('conflict', 'that prompt was handed over already');
      if (!at.own && p.from?.user_id !== at.from?.user_id) throw new TransportError('forbidden', 'only who wrote a prompt, or the owner of this computer, can take it back');
      c.prompts = c.prompts.filter((x) => x !== p);
      return { prompts: prompts(), listens: c.listens };
    }
    const result: SessionTranscriptResult = { items: [], prompts: prompts(), listens: c.listens };
    if (c.lines === null) return result;
    const lines = c.lines;
    const after = params['after'] as TranscriptCursor | null | undefined;
    let from: number;
    if (after && after.conversation === c.id && after.offset <= lines.length) from = after.offset;
    else {
      from = Math.max(0, lines.length - TRANSCRIPT_TAIL);
      result.reset = true;
      if (from > 0) result.earlier = true;
    }
    const to = Math.min(lines.length, from + TRANSCRIPT_PAGE);
    result.items = lines.slice(from, to).map((item) => ({ ...item }));
    result.cursor = { conversation: c.id, offset: to };
    if (to < lines.length) result.more = true;
    return result;
  }

  private answer(itemId: string, answer: string): unknown {
    const item = this.inbox.find((i) => i.id === itemId);
    if (!item) throw new TransportError('not_found', 'no such inbox item');
    const k = item.item;
    if ((answer === 'allow' || answer === 'always' || answer === 'deny') && k.kind !== 'held_mail' && k.kind !== 'held_task' && k.kind !== 'machine_join') {
      throw new TransportError('bad_request', 'only held mail, held tasks and machine joins are allowed or denied');
    }
    if (k.kind === 'machine_join') {
      if (answer !== 'allow' && answer !== 'deny') throw new TransportError('bad_request', 'a machine join is allowed or denied');
      const member = this.roster.find((m) => m.user_id === k.user_id);
      if (k.new_member) {
        if (answer === 'allow') this.roster.push({ user_id: k.user_id, name: k.name, email: k.email, role: 'member', you: false, grant: { ...this.defaultGrant }, grant_is_default: true, machines: [{ machine_id: k.machine_id, name: k.machine_name, online: true, this_machine: false, grants_for_you: null }] });
        this.emitRoster();
        this.inbox = this.inbox.filter((i) => i.id !== itemId);
        this.emitInbox();
        return {};
      }
      if (!member) throw new TransportError('conflict', 'that account is no longer a member');
      // As the daemon: allowed, the machine is added (its next join attempt gets the roster); denied, its key is
      // remembered as removed.
      if (answer === 'allow') member.machines.push({ machine_id: k.machine_id, name: k.machine_name, online: false, this_machine: false, grants_for_you: null });
      else this.rememberRemoved(k.machine_id, k.machine_name, member);
      this.emitRoster();
    }
    if (k.kind === 'held_mail') {
      const m = this.mail.find((x) => x.mail.id === k.mail.id);
      if (m) {
        if (answer === 'deny') this.mail = this.mail.filter((x) => x !== m);
        else m.held = false;
      }
    }
    if (k.kind === 'held_task') {
      const task = this.tasks.find((t) => t.id === k.task.id);
      if (task) {
        // As the daemon (`give_task`): a task for a running agent that has exited since fails when allowed.
        const agent = k.task.to_agent;
        const gone = agent ? !Object.values(this.sessions).some((list) => list.some((s) => s.id === agent.session && s.status !== 'exited')) : false;
        if (answer === 'deny') task.state = 'refused';
        else if (gone && agent) {
          task.state = 'failed';
          task.result = { outcome: 'failed', body: `the agent ${agent.name} exited before the task was allowed`, mail: null };
        } else task.state = 'running';
        task.updated_at = Date.now();
        this.later(() => this.emit({ event: 'tasks', data: { workspace: this.wsId(), task: { ...task } } }));
      }
    }
    // As the daemon: "always" on held mail or a held task sets mail: allow for that member (keeping the role).
    if (answer === 'always' && (k.kind === 'held_mail' || k.kind === 'held_task')) {
      const from = k.kind === 'held_mail' ? k.mail.from_user : k.task.from_user;
      const member = this.roster.find((m) => m.user_id === from);
      if (member && !member.you) {
        member.grant = { ...(member.grant ?? this.defaultGrant), mail: 'allow' };
        member.grant_is_default = false;
        this.emitRoster();
      }
    }
    this.inbox = this.inbox.filter((i) => i !== item);
    this.emitInbox();
    return {};
  }

  private typed(s: SessionInfo, text: string): void {
    const term = this.terminals.get(s.id) as Terminal;
    for (const ch of text) {
      if (ch === '\r') {
        const line = term.line;
        term.line = '';
        if (s.kind === 'shell') {
          const out = line.trim() === 'ls' ? 'README.md  docs  package.json  src\n' : line.trim() ? `mock: ${line.trim()}: the mock daemon only knows ls\n` : '';
          this.write(s, enc(`\n${out}`));
          this.write(s, utf8(this.prompt(s)));
        } else {
          this.write(s, enc(`\n\n⏺ (mock) Working on: ${line.trim() || '…'}\n`));
          this.setStatus(s, 'working');
          setTimeout(() => {
            this.write(s, enc('⏺ Done.\n\n> '));
            this.setStatus(s, 'idle');
          }, this.options.live ? 2500 : 0);
        }
      } else if (ch === '\x7f') {
        if (term.line.length > 0) {
          term.line = term.line.slice(0, -1);
          this.write(s, utf8('\b \b'));
        }
      } else if (ch >= ' ') {
        term.line += ch;
        this.write(s, utf8(ch));
      }
    }
  }
}

/** The first 16 hex characters of a machine id in groups of four (as the daemon says it). */
export function fingerprintOf(machine: MachineId): string {
  return (machine.slice(0, 16).match(/.{1,4}/g) ?? []).join('-');
}

/** Why a computer refuses this one, as the daemon says it; null when it lets it in. */
function refusalOf(letsYou: OwnAccess, name: string, me: string): string | null {
  if (letsYou === 'waiting') return `${name} waits for your word before it lets ${me} in. On ${name}: smurg computers allow ${me}`;
  if (letsYou === 'blocked') return `${name} blocked ${me}. On ${name}: smurg computers allow ${me}`;
  if (letsYou === 'off') return `${name} lets no other computer in (smurg settings --own-computers off)`;
  return null;
}
