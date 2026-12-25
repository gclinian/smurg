// The hosted page in Chrome against real daemons: log in, type the workspace's code, the owner allows it, and a
// terminal on the owner's computer is there to type into; the owner reaches their own computer without a code.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import type { Server } from 'node:http';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright-core';
import { chromeLaunchOptions, systemChrome } from '../src/chrome.ts';
import { ANN, BO, Daemon, cleanEnv, freePort, serveUi, startProcess, stopProcess, until, type Person, type Started } from '../src/harness.ts';
import { RELAY, REPO } from '../src/paths.ts';

const DIST = join(REPO, 'apps', 'web', 'dist-web');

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
  // A refusal of the page's own policy is a line of the console, not an error of a script.
  page.on('console', (m) => void (m.text().includes('Content Security Policy') && errors.push(m.text())));
  return page;
}

/** The relay's development form, as the Google page is in production. */
async function logIn(page: Page, who: Person): Promise<void> {
  await page.getByRole('button', { name: 'Continue with Google' }).click();
  await page.waitForURL((u) => u.href.startsWith(relayUrl));
  await page.locator('input[name=name]').fill(who.name);
  await page.locator('input[name=email]').fill(who.email);
  await page.locator('input[name=email]').press('Enter');
  await page.waitForURL((u) => u.href.startsWith(pageUrl));
}

const SHOTS = process.env['SMURG_E2E_SHOTS'];
/** A picture of a page for a person to look at, when a folder for them is named. */
async function shot(page: Page, name: string): Promise<void> {
  if (SHOTS) await page.screenshot({ path: join(SHOTS, `${name}.png`) });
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
  writeFileSync(join(root, 'proj', 'notes.md'), 'hello from the owner\n');
  await a.cli(['workspace', 'create', join(root, 'proj'), '--name', 'team']);
  // The page with the headers it is deployed with; the relay they name is this test's.
  const csp = /^ {2}Content-Security-Policy: (.*)$/m.exec(readFileSync(join(DIST, '_headers'), 'utf8'))?.[1] ?? '';
  const here = csp.replace('https://relay.smurg.ai wss://relay.smurg.ai', `${relayUrl} ${relayUrl.replace('http', 'ws')}`);
  expect(here).toContain(relayUrl);
  server = await serveUi(uiPort, DIST, true, { 'content-security-policy': here });
  const chrome = systemChrome();
  if (!chrome) throw new Error('no system Chrome');
  const tmp = join(root, 'chrome-tmp');
  mkdirSync(tmp);
  savedTmp = process.env['TMPDIR'];
  process.env['TMPDIR'] = tmp;
  browser = await chromium.launch(chromeLaunchOptions(chrome, tmp));
});

afterAll(async () => {
  // What the pages show at the end, or where a step failed.
  for (const [i, c] of contexts.entries()) for (const [j, p] of c.pages().entries()) await shot(p, `end-${i}-${j}`).catch(() => {});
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
  let cy: Page;

  it('shows the owner their computer after the login, and the code', async () => {
    ann = await person();
    await ann.goto(pageUrl);
    await ann.getByRole('button', { name: 'Continue with Google' }).waitFor();
    await shot(ann, '1-login');
    await logIn(ann, ANN);
    // The home page lists the workspace, with the computer of hers that is in it.
    const team = ann.getByRole('button', { name: 'Open team', exact: true });
    await team.waitFor();
    expect(await team.locator('.tile-route').count()).toBe(1);
    await shot(ann, '2-home-owner');
    await team.click();
    await ann.locator('.sidebar-new:enabled').waitFor();
    await ann.getByRole('button', { name: 'Workspace settings' }).click();
    await ann.getByRole('button', { name: 'Invites' }).click();
    const code = ann.locator('.code-section .login-code-value');
    await code.waitFor();
    await shot(ann, '3-code');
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
    await shot(bo, '4-waiting');

    // Ann allows it, from her own browser.
    await ann.getByRole('button', { name: /^Inbox/ }).click();
    await ann.getByRole('article', { name: 'Bo asks to join' }).waitFor();
    await shot(ann, '5-inbox');
    await ann.getByRole('article', { name: 'Bo asks to join' }).getByRole('button', { name: /Allow/ }).click();
    await bo.getByText('You are in team.').waitFor();
  });

  it('starts a shell on the owner’s computer and types into it', async () => {
    await bo.locator('.sidebar-new:enabled').click();
    const dialog = bo.getByRole('dialog');
    await dialog.getByText('Shell', { exact: true }).click();
    await dialog.getByRole('button', { name: 'Start' }).click();
    await bo.locator('.xterm-rows').first().waitFor();
    // The new terminal takes the keyboard by itself, a frame after its dialog is gone: typing starts then.
    await bo.locator('.xterm-helper-textarea:focus').waitFor();
    await bo.keyboard.type('echo web-$((40+2))-bo\n');
    await screenHas(bo, 'web-42-bo');

    // Ann watches the same terminal: the second press of the workspace's settings shows the terminals again.
    await ann.getByRole('button', { name: 'Workspace settings' }).click();
    await ann.locator('button.tree-session').first().click();
    await screenHas(ann, 'web-42-bo');
    await shot(bo, '6-bo-terminal');
    await shot(ann, '7-ann-terminal');
  });

  it('opens a file of the owner’s computer in the editor', async () => {
    await bo.getByRole('button', { name: 'Code', exact: true }).click();
    await bo.getByText('notes.md').click();
    await bo.locator('.monaco-editor .view-lines').first().waitFor();
    await until('the editor shows the file', async () => ((await bo.locator('.monaco-editor .view-lines').first().textContent()) ?? '').includes('hello'));
    await shot(bo, '8-code');
    // The second press of Code goes back to the terminal.
    await bo.getByRole('button', { name: 'Code', exact: true }).click();
    await screenHas(bo, 'web-42-bo');
  });

  it('goes home by the way back at the top left, and opens the workspace again', async () => {
    await bo.locator('.sidebar .sidebar-back').click();
    const team = bo.getByRole('button', { name: 'Open team', exact: true });
    await team.waitFor();
    await shot(bo, '8b-home-member');
    await team.click();
    await screenHas(bo, 'web-42-bo');
  });

  it('is back in the same terminal after the page is loaded again', async () => {
    await bo.reload();
    await screenHas(bo, 'web-42-bo');
  });

  it('opens an invite link, also through the login', async () => {
    const { link } = await a.json<{ link: string }>(['invite']);
    cy = await person();
    const url = new URL(link);
    await cy.goto(`${new URL(pageUrl).origin}${url.pathname}?relay=${encodeURIComponent(relayUrl)}${url.hash}`);
    await cy.getByText('Log in to join the workspace').waitFor();
    expect(cy.url()).not.toContain('#');
    await logIn(cy, { name: 'Cy', email: 'cy@example.com' });
    // Opening an address joins nothing by itself: the person is shown it and goes on.
    await cy.getByText('Go on only if you know who sent it').waitFor();
    expect((await a.json<{ members: unknown[] }>(['members'])).members).toHaveLength(2);
    await cy.getByRole('button', { name: 'Ask to join' }).click();
    await cy.locator('.sidebar-new:enabled').waitFor();
  });

  it('keeps one tab connected, and logs out', async () => {
    const second = await (contexts[1] as BrowserContext).newPage();
    await second.goto(pageUrl);
    await bo.getByText('smurg is open in another tab').waitFor();
    const kept = (): Promise<string[]> => second.evaluate(() => Object.keys(localStorage).filter((k) => /"spaces"/.test(localStorage.getItem(k) ?? '')));
    expect(await kept()).toHaveLength(1);
    // The account's menu at the end of the top bar: who is logged in, and the way out.
    await second.getByRole('button', { name: `Account: ${BO.name}` }).click();
    await second.getByRole('menu').getByText(BO.email).waitFor();
    await shot(second, '9-menu');
    await second.getByRole('menuitem', { name: 'Log out' }).click();
    await second.getByRole('button', { name: 'Continue with Google' }).waitFor();
    // The browser's key and the workspaces are gone with the login.
    expect(await kept()).toEqual([]);
    await second.reload();
    await second.getByRole('button', { name: 'Continue with Google' }).waitFor();
  });

  it('deletes the workspace from the owner’s home, and it is over for the others', async () => {
    const { code } = await a.json<{ code: string }>(['code']);
    await ann.locator('.sidebar .sidebar-back').click();
    await ann.getByRole('button', { name: 'Delete or leave team' }).click();
    const dialog = ann.getByRole('dialog');
    // Bo's shell runs on this computer: it is named before anything ends.
    await dialog.getByText('These running sessions end:').waitFor();
    await shot(ann, '10-delete');
    await dialog.getByRole('button', { name: 'Delete workspace' }).click();
    await ann.getByText('Deleted team.').waitFor();
    await ann.locator('.home-none').waitFor();
    await shot(ann, '11-deleted');
    expect((await a.json<{ workspaces: unknown[] }>(['workspace', 'list'])).workspaces).toEqual([]);
    expect(readFileSync(join(root, 'proj', 'notes.md'), 'utf8')).toContain('hello');

    // Cy's page is told, and clears it from its own list.
    await cy.getByText('The workspace team ended').waitFor();
    await cy.locator('.sidebar .sidebar-back').click();
    await cy.getByRole('button', { name: 'Leave team' }).click();
    await shot(cy, '12-ended-member');
    await cy.getByRole('dialog').getByRole('button', { name: 'Remove from the list' }).click();
    await cy.locator('.home-none').waitFor();

    // The code went with the workspace.
    await cy.getByLabel('Workspace code or id').fill(code);
    await cy.getByRole('button', { name: 'Ask to join' }).click();
    await cy.getByRole('alert').waitFor();
  });

  it('had no script error', () => {
    expect(errors).toEqual([]);
  });
});
