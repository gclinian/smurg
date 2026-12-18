// The stage of the site's pictures and of its recording (public/shots/demo*.webp): a dev relay, two daemons (Ann on
// `ann-laptop`, Bo on `bo-desktop`), the built page (apps/web/dist-web, the one web.smurg.ai serves), and a browser
// without a screen with a page for each of them, logged in at the dev relay as that person. Sessions run the real
// Claude Code with the login of whoever runs this.
//
//   STAGE_DIR=<an empty private folder> VW=1280 VH=740 node apps/site/scripts/demo-stage.mjs
//
// Before: `cargo build -p smurg-cli -p smurg-relay-dev` and `pnpm run build:web`. The browser is the system's
// Chrome (STAGE_CHROME names another one); STAGE_ENGINE=webkit or firefox takes that engine of the playwright-core
// of apps/e2e instead (PLAYWRIGHT_BROWSERS_PATH). STAGE_CLAUDE names the program the daemons start as Claude Code.
// It prints READY, then runs until `stop`. It takes JavaScript over the Unix socket <STAGE_DIR>/ctl.sock (no TCP
// port: other people may be logged in on the computer) and answers with the result:
//
//   printf '%s' "return await cli('ann', 'status')" | nc -U "$STAGE_DIR/ctl.sock"
//   echo stop | nc -U "$STAGE_DIR/ctl.sock"
//
// In that JavaScript: `ann` and `bo` (the pages, at the home of the hosted page after the login),
// `openPage(who, locale)` (a new page of that person; it replaces S[who]), `cli(who, ...args)` (the smurg command
// as that person), `say(page, text)` (type into the page's first terminal and press Enter), `status(who)`,
// `settle()` (until both agents are idle for a while) and `record(page, name, text)` (the take: screenshots of
// `page` into <STAGE_DIR>/<name>/ while `text` is typed and both agents work, with `times.json` for
// demo-assemble.py). How the committed pictures and recording were made, step by step: apps/site/README.md.
import { createRequire } from 'node:module';
import { spawn, execFile } from 'node:child_process';
import { createServer } from 'node:http';
import { createServer as netServer } from 'node:net';
import { existsSync, mkdirSync, openSync, readFileSync, rmSync, chmodSync } from 'node:fs';
import { extname, join, normalize, dirname } from 'node:path';

import { fileURLToPath } from 'node:url';
import { writeFileSync } from 'node:fs';

const SITE = process.env.STAGE_DIR;
if (!SITE) { console.error('STAGE_DIR is not set'); process.exit(2); }
const REPO = join(dirname(fileURLToPath(import.meta.url)), '../../..');
const BIN = join(REPO, 'target/debug');
const DIST = join(REPO, 'apps/web/dist-web');
const require = createRequire(join(REPO, 'apps/e2e/package.json'));
const pw = require('playwright-core');

const baseEnv = {
  HOME: process.env.HOME, USER: process.env.USER, LOGNAME: process.env.LOGNAME, LANG: 'en_US.UTF-8',
  SHELL: process.platform === 'darwin' ? '/bin/zsh' : '/bin/bash',
  PATH: `${BIN}:${dirname(process.execPath)}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin`,
};
const procs = [];
function start(name, bin, args, env) {
  const fd = openSync(join(SITE, `${name}.log`), 'a');
  const proc = spawn(bin, args, { env: { ...baseEnv, ...env }, cwd: SITE, stdio: ['ignore', fd, fd] });
  proc.exited = new Promise((r) => proc.once('exit', r));
  procs.push({ name, proc });
  console.log(`started ${name} pid ${proc.pid}`);
  return proc;
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, check, ms = 30000) {
  const end = Date.now() + ms;
  for (;;) {
    try { if (await check()) return true; } catch {}
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(150);
  }
}
const freePort = () => new Promise((r) => { const s = netServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });

const people = {
  ann: { home: join(SITE, 'h/ann'), name: 'Ann', email: 'ann@example.com', machine: 'ann-laptop' },
  bo: { home: join(SITE, 'h/bo'), name: 'Bo', email: 'bo@example.com', machine: 'bo-desktop' },
};
// Each computer's name is in its daemon's config, written before its first start: otherwise it is the host name
// of the computer the stage runs on, which the home of the hosted page and `smurg status` would show.
for (const p of Object.values(people)) {
  mkdirSync(p.home, { recursive: true });
  if (!existsSync(join(p.home, 'config.json'))) writeFileSync(join(p.home, 'config.json'), `${JSON.stringify({ machine_name: p.machine })}\n`);
}
function cli(who, ...args) {
  return new Promise((resolve) => execFile(join(BIN, 'smurg'), args, { env: { ...baseEnv, SMURG_HOME: people[who].home }, timeout: 40000 },
    (error, out, err) => resolve(`${out}${err}${error ? `[exit ${error.code}]` : ''}`)));
}
const ok = async (who, ...args) => (!(await cli(who, ...args)).includes('[exit'));

const relayPort = await freePort();
const uiPort = await freePort();
const relay = `http://127.0.0.1:${relayPort}`;
const origin = `http://127.0.0.1:${uiPort}`;
// A page on loopback may name its relay; the relay lets this origin use its login.
const pageUrl = `${origin}/?relay=${encodeURIComponent(relay)}`;
start('relay', join(BIN, 'smurg-relay-dev'), ['--port', String(relayPort), '--web-origin', origin], {});
await until('relay', async () => (await fetch(`${relay}/.well-known/jwks.json`)).ok);
for (const [who, p] of Object.entries(people)) {
  p.proc = start(`daemon-${who}`, join(BIN, 'smurg'), ['daemon'], { SMURG_HOME: p.home, ...(process.env.STAGE_CLAUDE ? { SMURG_CLAUDE_BIN: process.env.STAGE_CLAUDE } : {}) });
  await until(`daemon ${who}`, () => ok(who, 'status'));
  console.log(await cli(who, 'login', '--relay', relay, '--dev-name', p.name, '--dev-email', p.email));
}

const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.json': 'application/json', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2', '.ttf': 'font/ttf', '.wasm': 'application/wasm', '.txt': 'text/plain; charset=utf-8' };
// The built page: a path that is no file is the page itself (/join/…), as the deployed Worker answers.
const ui = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  let file = join(DIST, normalize(path === '/' ? '/index.html' : path));
  if (!file.startsWith(DIST)) return res.writeHead(404).end();
  if (!existsSync(file) || !extname(file)) file = join(DIST, 'index.html');
  res.writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store' });
  res.end(readFileSync(file));
});
await new Promise((r) => ui.listen(uiPort, '127.0.0.1', r));

const tmp = join(SITE, 'tmp');
mkdirSync(tmp, { recursive: true });
process.env.TMPDIR = tmp;
const engine = process.env.STAGE_ENGINE ?? 'chromium';
const chrome = process.env.STAGE_CHROME ?? (process.platform === 'darwin' ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/google-chrome');
const browser = await pw[engine].launch({ headless: true, ...(engine === 'chromium' ? { executablePath: chrome } : {}) });
console.log(`engine ${engine} ${browser.version()}`);
const pageErrors = [];
// A person's browser: a profile of its own, logged in through the relay's development form (the Google page in
// production). It ends at the home of the hosted page, which lists that person's computer.
async function openPage(who, locale = 'en-US') {
  const context = await browser.newContext({ viewport: { width: Number(process.env.VW ?? 1440), height: Number(process.env.VH ?? 900) }, deviceScaleFactor: 2, colorScheme: 'dark', locale });
  const page = await context.newPage();
  page.on('pageerror', (e) => pageErrors.push(`${who}: ${e.message}`));
  await page.goto(pageUrl);
  await page.locator('.auth-google').click();
  await page.waitForURL((u) => u.href.startsWith(relay));
  await page.locator('input[name=name]').fill(people[who].name);
  await page.locator('input[name=email]').fill(people[who].email);
  await page.locator('input[name=email]').press('Enter');
  await page.waitForURL((u) => u.href.startsWith(origin));
  await page.locator('.home').waitFor();
  S[who] = page;
  return page;
}
const S = { pw, browser, people, cli, until, sleep, openPage, pageErrors, SITE, relay, pageUrl };
await openPage('ann');
await openPage('bo');

// The status of a person's (only) session: idle, working, waiting.
S.status = async (who) => ((await cli(who, 'session', 'list', '--json')).match(/"status": "(\w+)"/) || [])[1];
// Until both agents have been idle for nine seconds.
S.settle = async (ms = 240000) => {
  const end = Date.now() + ms;
  let both = 0;
  while (Date.now() < end) {
    if ((await S.status('ann')) === 'idle' && (await S.status('bo')) === 'idle') {
      both = both || Date.now();
      if (Date.now() - both > 9000) return true;
    } else both = 0;
    await sleep(700);
  }
  return false;
};
// A page takes typed text that is not on a key (Chinese) only while it is the one in front.
S.say = async (page, text, delay = 5) => {
  await page.bringToFront();
  await page.locator('.xterm').first().click();
  await sleep(300);
  await page.keyboard.type(text, { delay });
  await sleep(300);
  await page.keyboard.press('Enter');
};
// The take: a screenshot of `page` about nine times a second into <STAGE_DIR>/<name>/ while `text` is typed into
// its first terminal (Ann's own session) and until Ann's agent has had two turns (it sends and ends its turn; the
// answer wakes it) and both agents are idle again.
S.record = async (page, name, text, delay = 36) => {
  const dir = join(SITE, name);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const rec = { on: true, times: [], events: [] };
  const mark = (what) => rec.events.push([what, Date.now()]);
  const shots = (async () => {
    for (let n = 0; rec.on; n++) {
      const t = Date.now();
      await page.screenshot({ path: join(dir, `f${String(n).padStart(4, '0')}.png`) });
      rec.times.push(t);
      const left = 110 - (Date.now() - t);
      if (left > 0) await sleep(left);
    }
  })();
  await page.bringToFront();
  await sleep(1500);
  await page.locator('.xterm').first().click();
  await sleep(600);
  mark('typing');
  await page.keyboard.type(text, { delay });
  await sleep(500);
  await page.keyboard.press('Enter');
  mark('enter');
  let turns = 0, last = 'idle', idleSince = 0;
  const end = Date.now() + 240000;
  while (Date.now() < end) {
    const a = await S.status('ann'), b = await S.status('bo');
    if (a !== last) { mark(`ann ${a}`); if (a === 'working') turns++; last = a; }
    if (turns >= 2 && a === 'idle' && b === 'idle') {
      idleSince = idleSince || Date.now();
      if (Date.now() - idleSince > 5000) break;
    } else idleSince = 0;
    await sleep(400);
  }
  mark('done');
  await sleep(1000);
  rec.on = false;
  await shots;
  writeFileSync(join(dir, 'times.json'), JSON.stringify({ times: rec.times, events: rec.events }));
  return { frames: rec.times.length, seconds: (rec.times.at(-1) - rec.times[0]) / 1000 };
};

async function stop() {
  await browser.close().catch(() => {});
  ui.close();
  for (const who of ['ann', 'bo']) console.log(who, await cli(who, 'stop'));
  await sleep(3000);
  for (const { name, proc } of procs.reverse()) {
    if (proc.exitCode === null && proc.signalCode === null) {
      console.log(`SIGTERM ${name} ${proc.pid}`);
      proc.kill('SIGTERM');
      await Promise.race([proc.exited, sleep(8000)]);
      if (proc.exitCode === null && proc.signalCode === null) proc.kill('SIGKILL');
    }
  }
  rmSync(sock, { force: true });
  console.log('stopped');
}

const sock = join(SITE, 'ctl.sock');
rmSync(sock, { force: true });
const AsyncFunction = (async () => {}).constructor;
const ctl = netServer({ allowHalfOpen: true }, (c) => {
  let code = '';
  c.on('data', (d) => { code += d; });
  c.on('error', () => {});
  c.on('end', async () => {
    if (code.trim() === 'stop') { await stop(); c.end('stopped\n'); ctl.close(); setTimeout(() => process.exit(0), 300); return; }
    try {
      const out = await new AsyncFunction('S', `with (S) { return await (async () => { ${code} })(); }`)(S);
      c.end(typeof out === 'string' ? out + '\n' : JSON.stringify(out ?? null, null, 1) + '\n');
    } catch (e) { c.end(`ERROR ${e.message}\n`); }
  });
});
ctl.listen(sock, () => { chmodSync(sock, 0o600); console.log('READY'); });
