// The stack the scenarios run against: a dev relay, two daemons ("machines" A and B, each with its own short
// SMURG_HOME and its UI bridge), the built interface served over loopback, and one headless system Chrome with a
// page per daemon. Everything started here is recorded by pid and stopped by that pid in stop(); every folder is
// under one temp root that stop() removes, also when a scenario failed.
import { execFile, spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { createServer as createNetServer } from 'node:net';
import { extname, join, normalize } from 'node:path';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright-core';
import { chromeLaunchOptions, systemChrome } from './chrome.ts';
import { RELAY, REPO, SMURG, TEST_CLAUDE, UI_DIST } from './paths.ts';

// ---- waiting ------------------------------------------------------------------------------------------------

/** Polls `check` until it is true; throws with `what` (and the last value seen) after `timeoutMs`. Never a fixed sleep. */
export async function until(what: string, check: () => boolean | Promise<boolean>, timeoutMs = 30_000): Promise<void> {
  const end = Date.now() + timeoutMs;
  let last: unknown = null;
  for (;;) {
    try {
      if (await check()) return;
    } catch (error) {
      last = error;
    }
    if (Date.now() > end) throw new Error(`timed out after ${timeoutMs} ms waiting for: ${what}${last ? ` (last error: ${String(last)})` : ''}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

// ---- processes ------------------------------------------------------------------------------------------------

export async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createNetServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = typeof address === 'object' && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

export interface Started {
  readonly name: string;
  readonly proc: ChildProcess;
  readonly exited: Promise<void>;
}

/** Starts a program with its output in `log`; remembers its pid. */
export function startProcess(name: string, command: string, args: string[], env: NodeJS.ProcessEnv, log: string): Started {
  const fd = openSync(log, 'a');
  const proc = spawn(command, args, { env, stdio: ['ignore', fd, fd], cwd: REPO });
  closeSync(fd);
  const exited = new Promise<void>((resolve) => proc.once('exit', () => resolve()));
  return { name, proc, exited };
}

/** SIGTERM to that pid, SIGKILL to the same pid when it has not exited after `graceMs`. */
export async function stopProcess(p: Started, graceMs = 10_000): Promise<void> {
  if (p.proc.exitCode !== null || p.proc.signalCode !== null) return;
  p.proc.kill('SIGTERM');
  const done = await Promise.race([p.exited.then(() => true), new Promise<boolean>((r) => setTimeout(() => r(false), graceMs))]);
  if (!done && p.proc.exitCode === null && p.proc.signalCode === null) {
    p.proc.kill('SIGKILL');
    await p.exited;
  }
}

/**
 * The environment of everything the stack starts: without smurg's variables and without Claude Code's. Inside a smurg
 * session the commands act as that session (and the people commands answer `owner_only` in a session that works for
 * another member), and a `CLAUDE_PID` names a Claude Code's link file, so a test run started from a Claude Code
 * terminal must not pass them on.
 */
export function cleanEnv(extra: Record<string, string>): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (key.startsWith('SMURG_') || key === 'CLAUDECODE' || key === 'CLAUDE_PID' || key.startsWith('CLAUDE_CODE_') || value === undefined) continue;
    env[key] = value;
  }
  env['PATH'] = `${join(REPO, 'target', 'debug')}:${process.env['PATH'] ?? '/usr/bin:/bin'}`;
  return { ...env, ...extra };
}

// ---- the daemons ----------------------------------------------------------------------------------------------

export class Daemon {
  readonly label: string;
  readonly home: string;
  readonly bridgePort: number;
  readonly log: string;
  private process: Started | null = null;
  private readonly onStart: (p: Started) => void;

  constructor(label: string, home: string, bridgePort: number, onStart: (p: Started) => void) {
    this.label = label;
    this.home = home;
    this.bridgePort = bridgePort;
    this.log = join(home, '..', `daemon-${label}.log`);
    this.onStart = onStart;
    mkdirSync(home, { recursive: true, mode: 0o700 });
  }

  env(): NodeJS.ProcessEnv {
    return cleanEnv({ SMURG_HOME: this.home, SMURG_CLAUDE_BIN: TEST_CLAUDE });
  }

  get pid(): number | undefined {
    return this.process?.proc.pid;
  }

  async start(): Promise<void> {
    this.process = startProcess(`daemon ${this.label}`, SMURG, ['daemon', '--ui-bridge', String(this.bridgePort)], this.env(), this.log);
    this.onStart(this.process);
    const proc = this.process;
    await until(`the daemon ${this.label} answers (log: ${this.log})`, async () => {
      if (proc.proc.exitCode !== null) throw new Error(`the daemon ${this.label} exited: ${this.tail()}`);
      return (await this.tryCli(['status'])).ok;
    });
  }

  /** `smurg stop`, then waits for the process (by its pid) to exit. */
  async stop(): Promise<void> {
    const proc = this.process;
    if (!proc) return;
    await this.tryCli(['stop']);
    const done = await Promise.race([proc.exited.then(() => true), new Promise<boolean>((r) => setTimeout(() => r(false), 15_000))]);
    if (!done) await stopProcess(proc);
    this.process = null;
  }

  running(): boolean {
    return this.process !== null && this.process.proc.exitCode === null && this.process.proc.signalCode === null;
  }

  /** The owner token of the running daemon (a new one at every start). */
  token(): string {
    return readFileSync(join(this.home, 'run', 'owner.token'), 'utf8').trim();
  }

  async tryCli(args: string[]): Promise<{ ok: boolean; out: string }> {
    return new Promise((resolve) => {
      execFile(SMURG, args, { env: this.env(), timeout: 30_000 }, (error, stdout, stderr) => resolve({ ok: !error, out: `${stdout}${stderr}` }));
    });
  }

  async cli(args: string[]): Promise<string> {
    const r = await this.tryCli(args);
    if (!r.ok) throw new Error(`smurg ${args.join(' ')} (${this.label}) failed: ${r.out}`);
    return r.out;
  }

  async json<T>(args: string[]): Promise<T> {
    return JSON.parse(await this.cli(['--json', ...args])) as T;
  }

  tail(lines = 40): string {
    try {
      return readFileSync(this.log, 'utf8').split('\n').slice(-lines).join('\n');
    } catch {
      return '(no log)';
    }
  }
}

// ---- serving the interface ----------------------------------------------------------------------------------

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.wasm': 'application/wasm',
};

/**
 * A static server for the built interface (what the Tauri shell embeds), on 127.0.0.1. `fallback`: an address without
 * a file is the page itself, as the hosted page's Worker answers (`/join/…`).
 */
export async function serveUi(port: number, dist = UI_DIST, fallback = false, headers: Readonly<Record<string, string>> = {}): Promise<Server> {
  const server = createServer((req, res) => {
    const path = decodeURIComponent(new URL(req.url ?? '/', 'http://x').pathname);
    const rel = normalize(path === '/' ? '/index.html' : path);
    const asked = join(dist, rel);
    const file = fallback && !existsSync(asked) ? join(dist, 'index.html') : asked;
    if (!file.startsWith(dist) || !existsSync(file)) {
      res.writeHead(404).end('not found');
      return;
    }
    res.writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store', ...headers });
    res.end(readFileSync(file));
  });
  await new Promise<void>((resolve) => server.listen(port, '127.0.0.1', resolve));
  return server;
}

// ---- the stack ------------------------------------------------------------------------------------------------

export interface Person {
  readonly name: string;
  readonly email: string;
}

export const ANN: Person = { name: 'Ann', email: 'ann@example.com' };
export const BO: Person = { name: 'Bo', email: 'bo@example.com' };

export class Stack {
  /** One short temp root: Unix socket paths must stay under about 100 bytes. */
  readonly root: string;
  readonly a: Daemon;
  readonly b: Daemon;
  /** A third machine, Bo's second computer, started by startThird() for the scenarios that need it. */
  c: Daemon | null = null;
  /** More computers started by startComputer() (label d, e, …), with their pages. */
  readonly more: { daemon: Daemon; page: Page }[] = [];
  /** A's workspace folder (a git repository) and B's. */
  readonly projectA: string;
  readonly projectB: string;
  relayUrl = '';
  uiUrl = '';
  browser: Browser | null = null;
  pageA!: Page;
  pageB!: Page;
  pageC: Page | null = null;
  /** Every uncaught script error of every page, as `[page <label>] <message>`: a scenario at the end expects none. */
  readonly pageErrors: string[] = [];
  private contexts: BrowserContext[] = [];
  private readonly processes: Started[] = [];
  private server: Server | null = null;
  private savedTmp: string | undefined;

  private readonly track = (p: Started): void => void this.processes.push(p);

  private constructor(root: string, bridgeA: number, bridgeB: number) {
    this.root = root;
    this.a = new Daemon('a', join(root, 'a'), bridgeA, this.track);
    this.b = new Daemon('b', join(root, 'b'), bridgeB, this.track);
    this.projectA = join(root, 'proj');
    this.projectB = join(root, 'proj-bo');
  }

  static async start(): Promise<Stack> {
    const root = mkdtempSync('/tmp/sme');
    const [relayPort, bridgeA, bridgeB, uiPort] = [await freePort(), await freePort(), await freePort(), await freePort()];
    const stack = new Stack(root, bridgeA, bridgeB);
    try {
      await stack.boot(relayPort as number, uiPort as number);
    } catch (error) {
      console.error(stack.logs());
      await stack.stop();
      throw error;
    }
    return stack;
  }

  private async boot(relayPort: number, uiPort: number): Promise<void> {
    // A's project: a git repository with a commit (worktrees need one) and a file to edit together.
    mkdirSync(join(this.projectA, 'src'), { recursive: true });
    writeFileSync(join(this.projectA, 'src', 'app.ts'), 'export const port = 8080;\n');
    writeFileSync(join(this.projectA, '.env'), 'SECRET=not-for-teammates\n');
    writeFileSync(join(this.projectA, 'README.md'), '# proj\n');
    const git = (...args: string[]): void => {
      const r = spawnSync('git', ['-c', 'user.name=e2e', '-c', 'user.email=e2e@example.com', '-c', 'init.defaultBranch=main', '-c', 'commit.gpgsign=false', ...args], { cwd: this.projectA });
      if (r.status !== 0) throw new Error(`git ${args.join(' ')}: ${String(r.stderr)}`);
    };
    git('init', '-q');
    git('add', 'src', 'README.md');
    git('commit', '-q', '-m', 'init');
    mkdirSync(this.projectB, { recursive: true });

    const relay = startProcess('relay', RELAY, ['--port', String(relayPort)], cleanEnv({}), join(this.root, 'relay.log'));
    this.processes.push(relay);
    this.relayUrl = `http://127.0.0.1:${relayPort}`;
    await until('the dev relay answers', async () => {
      if (relay.proc.exitCode !== null) throw new Error('the relay exited');
      const r = await fetch(`${this.relayUrl}/.well-known/jwks.json`).catch(() => null);
      return r?.ok ?? false;
    });

    await Promise.all([this.a.start(), this.b.start()]);
    await this.a.cli(['login', '--relay', this.relayUrl, '--dev-name', ANN.name, '--dev-email', ANN.email]);
    await this.b.cli(['login', '--relay', this.relayUrl, '--dev-name', BO.name, '--dev-email', BO.email]);

    this.server = await serveUi(uiPort);
    this.uiUrl = `http://127.0.0.1:${uiPort}/`;

    const chrome = systemChrome();
    if (!chrome) throw new Error('no system Chrome');
    const chromeTmp = join(this.root, 'chrome-tmp');
    mkdirSync(chromeTmp);
    // playwright makes its profile under the Node process's temp dir: keep it in the stack's root.
    this.savedTmp = process.env['TMPDIR'];
    process.env['TMPDIR'] = chromeTmp;
    this.browser = await chromium.launch(chromeLaunchOptions(chrome, chromeTmp));
    this.pageA = await this.openPage(this.a);
    this.pageB = await this.openPage(this.b);
  }

  /**
   * A third daemon (machine C, its own SMURG_HOME and UI bridge) logged in as `person`, with a page of its own: a
   * second computer of an existing member. Its folder for the workspace is `projectC`.
   */
  async startThird(person: Person): Promise<{ daemon: Daemon; page: Page; folder: string }> {
    const third = await this.startNode('c', person);
    this.c = third.daemon;
    this.pageC = third.page;
    return third;
  }

  /**
   * One more computer of `person`'s account (label d, e, …): a daemon logged in with that account and nothing else,
   * in no workspace, with a page of its own. The computers of one account find each other through the relay.
   */
  async startComputer(label: string, person: Person): Promise<{ daemon: Daemon; page: Page; folder: string }> {
    const node = await this.startNode(label, person);
    this.more.push({ daemon: node.daemon, page: node.page });
    return node;
  }

  private async startNode(label: string, person: Person): Promise<{ daemon: Daemon; page: Page; folder: string }> {
    const daemon = new Daemon(label, join(this.root, label), await freePort(), this.track);
    await daemon.start();
    await daemon.cli(['login', '--relay', this.relayUrl, '--dev-name', person.name, '--dev-email', person.email]);
    const folder = join(this.root, `proj-${label}`);
    mkdirSync(folder, { recursive: true });
    const page = await this.openPage(daemon);
    return { daemon, page, folder };
  }

  pageUrl(d: Daemon): string {
    return `${this.uiUrl}?bridge=${d.bridgePort}&token=${d.token()}`;
  }

  private async openPage(d: Daemon): Promise<Page> {
    // The tests look for the interface's English text, whatever the language of this computer is.
    const context = await (this.browser as Browser).newContext({ viewport: { width: 1600, height: 1000 }, locale: 'en-US' });
    this.contexts.push(context);
    const page = await context.newPage();
    page.on('pageerror', (error) => {
      this.pageErrors.push(`[page ${d.label}] ${error.message}`);
      console.error(`[page ${d.label}] ${error.message}`);
    });
    // A native dialog (window.confirm, alert, prompt) is an error: the desktop app's webview never shows one, so a
    // button that asks with it does nothing there. The app asks with its own dialog (ui/confirm.tsx).
    page.on('dialog', (dialog) => {
      this.pageErrors.push(`[page ${d.label}] a native ${dialog.type()} dialog: ${dialog.message()}`);
      void dialog.dismiss();
    });
    await page.goto(this.pageUrl(d));
    return page;
  }

  /** After a daemon restart (it has a new owner token): load the page again with the new address. */
  async reloadPage(d: Daemon): Promise<void> {
    const page = d === this.a ? this.pageA : d === this.b ? this.pageB : this.pageC;
    await page?.goto(this.pageUrl(d));
  }

  logs(): string {
    const c = this.c ? [`--- daemon c (${this.c.log})`, this.c.tail()] : [];
    const more = this.more.flatMap(({ daemon }) => [`--- daemon ${daemon.label} (${daemon.log})`, daemon.tail()]);
    return [`--- daemon a (${this.a.log})`, this.a.tail(), `--- daemon b (${this.b.log})`, this.b.tail(), ...c, ...more].join('\n');
  }

  async stop(): Promise<void> {
    for (const context of this.contexts.splice(0)) await context.close().catch(() => {});
    await this.browser?.close().catch(() => {});
    this.browser = null;
    if (this.savedTmp === undefined) delete process.env['TMPDIR'];
    else process.env['TMPDIR'] = this.savedTmp;
    await new Promise<void>((resolve) => (this.server ? this.server.close(() => resolve()) : resolve()));
    // The daemons first (they end their own sessions), then the relay; each by the pid recorded at start.
    for (const d of [this.a, this.b, this.c, ...this.more.map((m) => m.daemon)]) if (d?.running()) await d.stop().catch(() => {});
    for (const p of this.processes.splice(0).reverse()) await stopProcess(p);
    rmSync(this.root, { recursive: true, force: true });
  }
}
