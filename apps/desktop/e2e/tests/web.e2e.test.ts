// The hosted page in Chrome against real daemons: log in, type the workspace's code, the owner allows it, and a
// terminal on the owner's computer is there to type into; the owner reaches their own computer without a code.
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import type { Server } from 'node:http';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright-core';
import { chromeLaunchOptions, systemChrome } from '../src/chrome.ts';
import { ANN, BO, Daemon, cleanEnv, freePort, serveUi, startProcess, stopProcess, until, type Person, type Started } from '../src/harness.ts';
import { RELAY, REPO } from '../src/paths.ts';

const DIST = join(REPO, 'apps', 'desktop', 'ui', 'dist-web');

let root = '';
let relayUrl = '';
let pageUrl = '';
let server: Server;
let browser: Browser;
let a: Daemon;
const processes: Started[] = [];
const contexts: BrowserContext[] = [];
const errors: string[] = [];
let savedTmp: string | undefined;

/** A person's browser: a profile of its own. */
async function person(): Promise<Page> {
  const context = await browser.newContext({ viewport: { width: 1500, height: 900 }, locale: 'en-US' });
  contexts.push(context);
  const page = await context.newPage();
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => m.type() === 'error' && console.error('[page]', m.text()));
  return page;
}

/** The relay's development form, as the Google page is in production. */
async function logIn(page: Page, who: Person): Promise<void> {
  await page.getByRole('button', { name: 'Log in' }).click();
  await page.waitForURL((u) => u.href.startsWith(relayUrl));
  await page.locator('input[name=name]').fill(who.name);
  await page.locator('input[name=email]').fill(who.email);
  await page.locator('input[name=email]').press('Enter');
  await page.waitForURL((u) => u.href.startsWith(pageUrl));
}

async function screenHas(page: Page, text: string): Promise<void> {
  await until(`the terminal shows ${text}`, async () => ((await page.locator('.xterm-rows').first().textContent()) ?? '').includes(text));
}

beforeAll(async () => {
  root = mkdtempSync('/tmp/smw');
  const [relayPort, bridge, uiPort] = [await freePort(), await freePort(), await freePort()];
  relayUrl = `http://127.0.0.1:${relayPort}`;
  const origin = `http://127.0.0.1:${uiPort}`;
  pageUrl = `${origin}/?relay=${encodeURIComponent(relayUrl)}`;
  const relay = startProcess('relay', RELAY, ['--port', String(relayPort), '--web-origin', origin], cleanEnv({}), join(root, 'relay.log'));
  processes.push(relay);
  await until('the dev relay answers', async () => (await fetch(`${relayUrl}/.well-known/jwks.json`).catch(() => null))?.ok ?? false);
  a = new Daemon('a', join(root, 'a'), bridge, (p) => void processes.push(p));
  await a.start();
  await a.cli(['login', '--relay', relayUrl, '--dev-name', ANN.name, '--dev-email', ANN.email]);
  mkdirSync(join(root, 'proj'));
  await a.cli(['workspace', 'create', join(root, 'proj'), '--name', 'team']);
  server = await serveUi(uiPort, DIST, true);
  const chrome = systemChrome();
  if (!chrome) throw new Error('no system Chrome');
  const tmp = join(root, 'chrome-tmp');
  mkdirSync(tmp);
  savedTmp = process.env['TMPDIR'];
  process.env['TMPDIR'] = tmp;
  browser = await chromium.launch(chromeLaunchOptions(chrome, tmp));
});

afterAll(async () => {
  // A step failed: what the pages showed.
  const dump = process.env['SMURG_E2E_SHOTS'];
  if (dump) for (const [i, c] of contexts.entries()) for (const [j, p] of c.pages().entries()) await p.screenshot({ path: join(dump, `web-${i}-${j}.png`) }).catch(() => {});
  for (const c of contexts) await c.close().catch(() => {});
  await browser?.close().catch(() => {});
  if (savedTmp === undefined) delete process.env['TMPDIR'];
  else process.env['TMPDIR'] = savedTmp;
  server?.close();
  await a?.stop().catch(() => {});
  for (const p of processes.reverse()) await stopProcess(p);
  rmSync(root, { recursive: true, force: true });
});

describe('the hosted page', () => {
  let bo: Page;
  let ann: Page;

  it('shows the owner their computer after the login, and the code', async () => {
    ann = await person();
    await ann.goto(pageUrl);
    await logIn(ann, ANN);
    await ann.getByRole('button', { name: /^Open team on / }).click();
    await ann.locator('.sidebar-new:enabled').waitFor();
    await ann.getByRole('button', { name: 'Settings' }).click();
    await ann.getByRole('button', { name: 'Invites' }).click();
    const code = ann.locator('.code-section .login-code-value');
    await code.waitFor();
    expect(await code.textContent()).toMatch(/^[A-Z0-9]{4}-[A-Z0-9]{4}$/);
  });

  it('lets a person with the code in when the owner allows it', async () => {
    const code = (await ann.locator('.code-section .login-code-value').textContent()) ?? '';
    bo = await person();
    await bo.goto(pageUrl);
    await logIn(bo, BO);
    await bo.getByLabel('Workspace code or id').fill('WRNG-CODE');
    await bo.getByRole('button', { name: 'Ask to join' }).click();
    await bo.getByRole('alert').waitFor();
    await bo.getByLabel('Workspace code or id').fill(code);
    await bo.getByRole('button', { name: 'Ask to join' }).click();
    await bo.getByText('Waiting for the owner to let you in').waitFor();

    // Ann allows it, from her own browser.
    await ann.getByRole('button', { name: /^Inbox/ }).click();
    await ann.getByRole('article', { name: 'Bo asks to join' }).getByRole('button', { name: /Allow/ }).click();
    await bo.getByText('You are in team.').waitFor();
  });

  it('starts a shell on the owner’s computer and types into it', async () => {
    await bo.locator('.sidebar-new:enabled').click();
    const dialog = bo.getByRole('dialog');
    await dialog.getByText('Shell', { exact: true }).click();
    await dialog.getByRole('button', { name: 'Start' }).click();
    await bo.locator('.xterm-rows').first().waitFor();
    await bo.keyboard.type('echo web-$((40+2))-bo\n');
    await screenHas(bo, 'web-42-bo');

    // Ann watches the same terminal.
    await ann.getByRole('button', { name: 'Terminals' }).click();
    await ann.locator('button.tree-session').first().click();
    await screenHas(ann, 'web-42-bo');
  });

  it('is back in the same terminal after the page is loaded again', async () => {
    await bo.reload();
    await screenHas(bo, 'web-42-bo');
  });

  it('opens an invite link, also through the login', async () => {
    const { link } = await a.json<{ link: string }>(['invite']);
    const cy = await person();
    const url = new URL(link);
    await cy.goto(`${new URL(pageUrl).origin}${url.pathname}?relay=${encodeURIComponent(relayUrl)}${url.hash}`);
    await cy.getByText('Log in to join the workspace').waitFor();
    expect(cy.url()).not.toContain('#');
    await logIn(cy, { name: 'Cy', email: 'cy@example.com' });
    await cy.locator('.sidebar-new:enabled').waitFor();
  });

  it('keeps one tab connected, and logs out', async () => {
    const second = await (contexts[1] as BrowserContext).newPage();
    await second.goto(pageUrl);
    await bo.getByText('smurg is open in another tab').waitFor();
    await second.getByRole('button', { name: 'Settings' }).click();
    await second.getByRole('button', { name: 'Account' }).click();
    await second.getByRole('button', { name: 'Log out' }).click();
    await second.getByRole('button', { name: 'Log in' }).waitFor();
    await second.reload();
    await second.getByRole('button', { name: 'Log in' }).waitFor();
  });

  it('had no script error', () => {
    expect(errors).toEqual([]);
  });
});
