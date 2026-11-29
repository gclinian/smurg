// An in-memory fake daemon behind the Transport interface: unit tests (`live: false`, driven with tick()) and
// `pnpm dev:mock` (`live: true`: working sessions print, statuses move, typed text is echoed). It applies the
// rules the real daemon does where the screens depend on them: input only on this machine or with the `agent`
// role, resize only on this machine, offline machines are unreachable, held mail and tasks wait in the inbox.
import { fromBase64, toBase64, utf8 } from '../base64.ts';
import type {
  Event,
  FileEntry,
  InboxItem,
  MachineId,
  MailView,
  MemberView,
  OpName,
  SessionInfo,
  Task,
  Topic,
  WorkspaceInfo,
  WorktreeInfo,
} from '../generated/index.ts';
import { BaseTransport, TransportError, type Params, type RequestOptions, type Result } from '../transport.ts';
import * as fx from './fixtures.ts';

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
}

const TAIL_KEEP = 256 * 1024;
const enc = (text: string): Uint8Array => utf8(text.replace(/\n/g, '\r\n'));

const WORKING_LINES = [
  '⏺ Read(src/currency.ts)\n  ⎿  Read 3 lines\n',
  '⏺ Edit(src/currency.test.ts)\n  ⎿  Added 18 lines\n',
  '⏺ Bash(pnpm test currency)\n',
  '  ⎿  ✓ formats USD (2 ms)\n     ✓ formats EUR (1 ms)\n     ✗ formats JPY without decimals\n',
  '⏺ The JPY case fails: the formatter is given minor units. Fixing the call site.\n',
  '\x1b[2m  ✻ Thinking…\x1b[0m\n',
];

export class MockTransport extends BaseTransport {
  readonly kind = 'mock' as const;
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
  readonly terminals = new Map<string, Terminal>();
  readonly attached = new Set<string>();
  /** Every request as received (tests). */
  readonly log: { op: string; params: unknown }[] = [];
  private topics = new Set<Topic>();
  private timers: ReturnType<typeof setInterval>[] = [];
  private seq = 100;
  private loginPending = false;
  private rosterVersion = fx.WORKSPACE.roster_version;

  constructor(options: MockOptions = {}) {
    super();
    this.options = options;
    this.workspaces = options.empty ? [] : [{ ...fx.WORKSPACE }];
    if (options.empty) this.account = null;
    this.roster = fx.members();
    this.sessions = fx.sessions();
    this.mail = fx.mail();
    this.tasks = fx.tasks();
    this.inbox = options.empty ? [] : fx.inbox(this.mail, this.tasks, this.sessions);
    this.worktrees = { [fx.M.ianLaptop]: fx.worktrees(), [fx.M.mei]: [{ name: 'checkout-app', branch: 'main', dirty: false, main: true }] };
    this.files = fx.fileText();
    for (const list of Object.values(this.sessions)) for (const s of list) this.terminals.set(s.id, this.newTerminal(s));
    queueMicrotask(() => this.setConnection({ state: 'connected' }));
    if (options.live) this.timers.push(setInterval(() => this.tick(), 900));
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
          if (s.machine !== fx.M.ianLaptop && term.ticks % 14 === 0) this.setStatus(s, 'idle');
        } else if (s.status === 'idle' && s.machine !== fx.M.ianLaptop && s.kind === 'claude' && term.ticks % 23 === 0) {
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
    setTimeout(() => this.setConnection({ state: 'connected' }), ms);
  }

  close(): void {
    for (const timer of this.timers) clearInterval(timer);
    this.timers = [];
  }

  private newTerminal(s: SessionInfo): Terminal {
    const term: Terminal = { chunks: [], base: 0, end: 0, cols: 100, rows: 30, line: '', ticks: 0 };
    const intro =
      s.kind === 'shell'
        ? `${this.prompt(s)}`
        : `\x1b[38;5;180m╭────────────────────────────────────────────╮\x1b[0m\n` +
          `\x1b[38;5;180m│\x1b[0m Claude Code (mock) · ${s.folder.padEnd(22)}\x1b[38;5;180m│\x1b[0m\n` +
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
      this.emit({ event: 'output', data: { workspace: fx.WORKSPACE.id, machine: s.machine, session: s.id, offset, data: toBase64(bytes) } });
    }
  }

  setStatus(s: SessionInfo, status: SessionInfo['status']): void {
    s.status = status;
    this.emitSessions(s.machine);
  }

  // ---- events --------------------------------------------------------------------------------------------

  private emit(event: Event): void {
    if (!this.topics.has(event.event as Topic)) return;
    if (this.connection().state !== 'connected') return;
    this.later(() => this.emitEvent(event));
  }

  private emitSessions(machine: MachineId): void {
    this.emit({ event: 'sessions', data: { workspace: fx.WORKSPACE.id, machine, sessions: [...(this.sessions[machine] ?? [])].map((s) => ({ ...s })) } });
  }

  private emitInbox(): void {
    this.emit({ event: 'inbox', data: { workspace: fx.WORKSPACE.id, items: [...this.inbox] } });
  }

  private emitRoster(): void {
    this.emit({ event: 'roster', data: { workspace: fx.WORKSPACE.id, roster_version: ++this.rosterVersion, members: structuredClone(this.roster) } });
  }

  private later(run: () => void): void {
    const ms = this.options.latencyMs ?? 0;
    if (ms > 0) setTimeout(run, ms);
    else queueMicrotask(run);
  }

  // ---- requests ------------------------------------------------------------------------------------------

  request<O extends OpName>(op: O, params: Params<O>, _options?: RequestOptions): Promise<Result<O>> {
    this.log.push({ op, params: structuredClone(params) });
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
    const machineId = id ?? fx.M.ianLaptop;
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

  private newId(prefix: string): string {
    return `${prefix}_${(this.seq++).toString(16).padStart(16, '0')}`;
  }

  private handle(op: OpName, p: unknown): unknown {
    const params = p as Record<string, unknown>;
    switch (op) {
      case 'status':
        return { version: '0.8.0-mock', protocol: 8, machine_id: fx.M.ianLaptop, machine_name: 'ian-laptop', account: this.account, workspaces: this.workspaces, pid: 4242 };
      case 'workspace.list':
        return { workspaces: this.workspaces };
      case 'workspace.create': {
        const folder = String(params['folder'] ?? '');
        if (!folder.startsWith('/')) throw new TransportError('bad_request', 'the folder must be an absolute path');
        const ws: WorkspaceInfo = { ...fx.WORKSPACE, name: (params['name'] as string | null) || folder.split('/').pop() || 'workspace', folder };
        this.workspaces = [ws];
        return { workspace: ws };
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
        return { roster_version: this.rosterVersion, members: structuredClone(this.roster) };
      case 'grant.set': {
        const member = this.roster.find((m) => m.user_id === params['member'] || m.name === params['member']);
        if (!member || member.you) throw new TransportError('not_found', 'no such member');
        const grant = { ...(member.grant ?? { role: 'viewer', mail: 'ask' }) };
        if (params['role']) grant.role = params['role'] as typeof grant.role;
        if (params['mail']) grant.mail = params['mail'] as typeof grant.mail;
        member.grant = grant;
        this.emitRoster();
        return { user_id: member.user_id, grant };
      }
      case 'invite.create': {
        if (!this.workspaces[0]?.owner) throw new TransportError('forbidden', 'only the owner machine can invite');
        const secret = this.newId('s').slice(2);
        return {
          link: `https://relay.smurg.ai/join/${fx.WORKSPACE.id}#k=Zm9vYmFyZmluZ2VycHJpbnQ&s=${secret}`,
          invite_id: secret.padEnd(32, '0'),
          expires_at: Date.now() + ((params['days'] as number | null) ?? 7) * 86_400_000,
          uses: (params['uses'] as number | null) ?? 1,
        };
      }
      case 'inbox.list':
        return { items: [...this.inbox] };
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
        const list = (this.sessions[m.id] ??= []);
        const base = kind === 'shell' ? 'shell' : 'claude';
        const name = (params['name'] as string | null) || `${base}-${list.filter((s) => s.name.startsWith(base)).length + 1}`;
        if (list.some((s) => s.name === name)) throw new TransportError('conflict', `a session named ${name} exists`);
        const worktree = (params['worktree'] as string | null) ?? null;
        const s: SessionInfo = {
          id: this.newId('s'),
          name,
          machine: m.id,
          kind,
          status: kind === 'claude' ? 'starting' : 'idle',
          title: (params['title'] as string | null) ?? null,
          folder: worktree ?? 'checkout-app',
          branch: worktree ? `smurg/${worktree}` : 'main',
          created_at: Date.now(),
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
        if (s.machine !== fx.M.ianLaptop) throw new TransportError('forbidden', 'only this machine resizes its sessions');
        const term = this.terminals.get(s.id) as Terminal;
        term.cols = Number(params['cols']);
        term.rows = Number(params['rows']);
        return {};
      }
      case 'session.close': {
        const s = this.findSession(String(params['session']));
        if (s.machine !== fx.M.ianLaptop) throw new TransportError('forbidden', 'only sessions on this machine can be closed here');
        this.write(s, enc('\n\x1b[2m[session ended]\x1b[0m\n'));
        this.setStatus(s, 'exited');
        return {};
      }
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
          read: false,
          held: false,
          reply_command: '',
        };
        this.mail.push(reply);
        this.emit({ event: 'mail', data: { workspace: fx.WORKSPACE.id, session: null, mail: reply } });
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
        if (m.id !== fx.M.ianLaptop && m.id !== fx.M.mei) return { entries: [] };
        const dir = ((params['dir'] as { path?: string } | undefined)?.path ?? '').replace(/\/$/, '');
        const all = fx.fileEntries(this.files);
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
        if (path === 'assets/logo.png') return { data: toBase64(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0, 0, 0, 0, 1, 2, 3])), modified: fx.NOW };
        const text = this.files[path];
        if (text === undefined) throw new TransportError('not_found', 'no such file');
        return { data: toBase64(utf8(text)), modified: fx.NOW - 3_600_000 };
      }
      case 'subscribe':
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

  private answer(itemId: string, answer: string): unknown {
    const item = this.inbox.find((i) => i.id === itemId);
    if (!item) throw new TransportError('not_found', 'no such inbox item');
    const k = item.item;
    if ((answer === 'allow' || answer === 'always' || answer === 'deny') && k.kind !== 'held_mail' && k.kind !== 'held_task') {
      throw new TransportError('bad_request', 'only held mail and tasks are allowed or denied');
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
        task.state = answer === 'deny' ? 'refused' : 'running';
        task.updated_at = Date.now();
        this.later(() => this.emit({ event: 'tasks', data: { workspace: fx.WORKSPACE.id, task: { ...task } } }));
      }
    }
    if (answer === 'always' && (k.kind === 'held_mail' || k.kind === 'held_task')) {
      const from = k.kind === 'held_mail' ? k.mail.from_user : k.task.from_user;
      const member = this.roster.find((m) => m.user_id === from);
      if (member?.grant) {
        member.grant = { ...member.grant, mail: 'allow' };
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
