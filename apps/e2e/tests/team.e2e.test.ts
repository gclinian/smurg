// The interface against the real daemon, end to end: a dev relay, two daemons (Ann's machine A, Bo's
// machine "bo-box"), the stand-in for Claude Code (smurg-test-claude, scripted by the prompt text), and the built
// interface in headless Chrome, one page per daemon. Every step is a click or a key in a page, and every check is
// on what a page shows (the CLI only sets up a starting state and reads the file on disk).
//
// The scenarios build on each other, in order: the workspace of the first is the one of all the others.
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Locator, Page } from 'playwright-core';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { ANN, BO, Stack, until } from '../src/harness.ts';
import { SMURG } from '../src/paths.ts';

let stack: Stack;
let A: Page;
let B: Page;
/** A's machine name (the host name: `workspace create` has no machine name). */
let aName = '';
const B_NAME = 'bo-box';

beforeAll(async () => {
  stack = await Stack.start();
  A = stack.pageA;
  B = stack.pageB;
  const status = await stack.a.json<{ machine_name: string }>(['status']);
  aName = status.machine_name;
});

afterAll(async () => {
  await stack?.stop();
});

/** Prints the daemons' logs when a scenario failed, then fails it. */
async function step(run: () => Promise<void>): Promise<void> {
  try {
    await run();
  } catch (error) {
    console.error(stack.logs());
    const pages: [string, Page | null][] = [['A', A], ['B', B], ['C', stack.pageC], ...stack.more.map(({ daemon, page }): [string, Page] => [daemon.label.toUpperCase(), page])];
    for (const [label, page] of pages) {
      if (!page) continue;
      const text = await page.locator('body').innerText().catch(() => '(no page)');
      console.error(`--- page ${label}\n${text.slice(0, 4000)}`);
    }
    throw error;
  }
}

// ---- reading and driving the pages ----------------------------------------------------------------------------

const visible = async (l: Locator, what: string, timeoutMs = 30_000): Promise<void> => {
  await until(what, async () => (await l.count()) > 0 && (await l.first().isVisible()), timeoutMs);
};
const gone = async (l: Locator, what: string, timeoutMs = 30_000): Promise<void> => {
  await until(what, async () => (await l.count()) === 0 || !(await l.first().isVisible()), timeoutMs);
};

// Code and Settings are toggles at the end of the top bar, the workspace's own settings one beside its name in the
// sidebar; the terminals are what shows when none is on.
type Toggle = 'Code' | 'Settings' | 'Workspace';
const view = async (page: Page, name: 'Terminals' | Toggle): Promise<void> => {
  const button = { Code: page.locator('.topbar button.view-code'), Settings: page.locator('.topbar button.view-settings'), Workspace: page.locator('.sidebar button.ws-settings') };
  const on = async (which: Toggle): Promise<boolean> => (await button[which].count()) > 0 && (await button[which].getAttribute('aria-pressed')) === 'true';
  if (name !== 'Terminals') {
    // The person's own Settings have no sidebar: they close first when the workspace's are asked for.
    if (name === 'Workspace' && (await on('Settings'))) await button.Settings.click();
    if (!(await on(name))) await button[name].click();
    return;
  }
  // Both settings close to what they were opened over, which may be code mode.
  if (await on('Settings')) await button.Settings.click();
  if (await on('Workspace')) await button.Workspace.click();
  if (await on('Code')) await button.Code.click();
};
const drawer = async (page: Page, name: 'Inbox' | 'Mail' | 'Tasks'): Promise<void> => {
  const button = page.locator('.drawer-toggles button', { hasText: name });
  if ((await button.getAttribute('aria-pressed')) !== 'true') await button.click();
};
const closeDrawer = async (page: Page): Promise<void> => {
  const close = page.locator('aside.drawer .drawer-close');
  if ((await close.count()) > 0) await close.click();
};
const settingsTab = (page: Page, name: string): Promise<void> => page.locator('.settings-nav button', { hasText: name }).click();

/** The pane of a session (`<machine>/<session>`). */
const pane = (page: Page, address: string): Locator => page.locator(`section.pane[aria-label$=": ${address}"]`);
const termText = async (p: Locator): Promise<string> => (await p.locator('.xterm-rows').innerText()).replace(/ /g, ' ');
const termShows = (p: Locator, text: string, what: string, timeoutMs = 30_000): Promise<void> =>
  until(`${what}: the terminal shows "${text}"`, async () => (await termText(p)).includes(text), timeoutMs);

/** Types into a terminal pane the way a person does: click it, then keys. */
async function typeInTerminal(page: Page, p: Locator, line: string): Promise<void> {
  await p.locator('.pane-body').click();
  await page.keyboard.type(line, { delay: 2 });
  await page.keyboard.press('Enter');
}

/**
 * The sidebar's head shows this workspace: its name, or, once the account has another computer, the picker of
 * computers and workspaces with it chosen.
 */
const workspaceShown = (page: Page, name: string, what: string, timeoutMs = 30_000): Promise<void> =>
  until(
    what,
    async () => {
      const plain = page.locator('.sidebar-head .ws-name', { hasText: name });
      if ((await plain.count()) > 0) return true;
      const picker = page.locator('.sidebar-head select.computer-picker');
      if ((await picker.count()) === 0) return false;
      return (await picker.evaluate((s: HTMLSelectElement) => s.selectedOptions[0]?.textContent ?? '')) === name;
    },
    timeoutMs,
  );
const machineRow = (page: Page, machine: string): Locator => page.locator('li.tree-machine', { has: page.locator('.tree-machine-name', { hasText: new RegExp(`^${machine}$`) }) });
const sessionButton = (page: Page, machine: string, name: string | RegExp): Locator =>
  machineRow(page, machine).locator('button.tree-session', { has: page.locator('.tree-session-name', { hasText: name }) });

/** The editor of the open tab (the other tabs' editors stay in the page, hidden). */
const activeEditor = (page: Page): Locator => page.locator('.code-editor-slot:not([hidden])');
/** The shared editor's text as Monaco renders it. */
const editorText = async (page: Page): Promise<string> => (await activeEditor(page).locator('.editor .view-lines').innerText()).replace(/ /g, ' ');

async function setGrantInUi(page: Page, member: string, role: 'Viewer' | 'Editor' | 'Agent'): Promise<void> {
  await view(page, 'Workspace');
  await settingsTab(page, 'People on this computer');
  const item = page.locator('li.member', { has: page.locator('.member-name', { hasText: member }) });
  if ((await item.locator('form.grant').count()) === 0) await item.locator('button.member-row').click();
  await item.getByRole('radio', { name: new RegExp(`^${role}`) }).check();
  await item.getByRole('button', { name: 'Save' }).click();
  await visible(page.locator('.notice', { hasText: `Saved what ${member} may do` }), `the grant of ${member} saved`);
}

// ---- the scenarios ----------------------------------------------------------------------------------------------

describe('the interface against two real daemons', () => {
  it('onboarding: a fresh daemon shows the welcome; after create, invite and join both pages show the same members and machines, online', () =>
    step(async () => {
      for (const page of [A, B]) await visible(page.getByRole('heading', { name: 'Welcome to smurg' }), 'the onboarding screen');
      // Ann creates the workspace in her project folder.
      await A.getByLabel('Project folder').fill(stack.projectA);
      await A.getByLabel('Name', { exact: true }).fill('demo');
      await A.getByRole('button', { name: 'Create workspace' }).click();
      await visible(A.locator('.ws-name', { hasText: 'demo' }), 'the workspace in A’s sidebar');
      // An invite from the Settings, listed there.
      await view(A, 'Workspace');
      await settingsTab(A, 'Invites');
      await A.getByRole('button', { name: 'Create link' }).click();
      const linkBox = A.locator('.invite-result code.copy-text').first();
      await visible(linkBox, 'the invite link');
      const link = (await linkBox.innerText()).trim();
      expect(link).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/join\/ws_/);
      await visible(A.locator('.invite-row', { hasText: '1 join(s) left' }), 'the invite in the list');
      // Bo joins from his onboarding screen.
      await B.getByLabel('Invite link').fill(link);
      await B.getByLabel('Folder on this computer').fill(stack.projectB);
      await B.getByLabel('Name of this computer').fill(B_NAME);
      await B.getByRole('button', { name: 'Join', exact: true }).click();
      // Both pages: both members, both machines, both online.
      for (const page of [A, B]) {
        for (const person of [ANN, BO]) await visible(page.locator('.tree-member-name', { hasText: person.name }), `${person.name} in the tree`);
        for (const machine of [aName, B_NAME]) await visible(machineRow(page, machine).locator('.online-on'), `${machine} online in the tree`);
      }
      // The used invite is spent; a second one is revoked from the list.
      await settingsTab(A, 'Invites');
      await A.getByRole('button', { name: 'Create link' }).click();
      await visible(A.locator('.invite-row', { hasText: 'Used up or expired' }), 'the used invite spent');
      const fresh = A.locator('.invite-row', { hasText: '1 join(s) left' });
      await visible(fresh, 'the second invite');
      await fresh.getByRole('button', { name: 'Revoke' }).click();
      // The app's own confirmation (0.8.1 asked with window.confirm, which the desktop webview never shows).
      await A.locator('dialog').getByRole('button', { name: 'Revoke' }).click();
      await gone(fresh, 'the revoked invite');
      expect(await A.locator('.invite-row').count()).toBe(1);
    }));

  it('a Claude session: started from the dialog, a typed prompt runs a turn; B watches read-only, then types with the agent role', () =>
    step(async () => {
      // Out of the box every member has the agent role here; Ann closes that with the one command first.
      await stack.a.cli(['grant', '--default', '--role', 'viewer']);
      await view(A, 'Terminals');
      await A.locator('.sidebar-new').click();
      const dialog = A.locator('dialog');
      await dialog.getByLabel('Name').fill('web');
      await dialog.getByRole('button', { name: 'Start' }).click();
      const paneA = pane(A, `${aName}/web`);
      await termShows(paneA, 'fake-claude ready', 'A');
      await visible(paneA.locator('.pane-head .status-idle'), 'the session idle');
      await typeInTerminal(A, paneA, 'run: sleep 3');
      await visible(paneA.locator('.pane-head .status-working'), 'the session working', 10_000);
      await visible(paneA.locator('.pane-head .status-idle'), 'the session idle again');
      await termShows(paneA, '[prompt] run: sleep 3', 'A');

      // B: the session in the tree, the same output, read-only with the note.
      const web = sessionButton(B, aName, 'web');
      await visible(web, 'A’s session in B’s tree');
      await web.click();
      const paneB = pane(B, `${aName}/web`);
      await termShows(paneB, 'fake-claude ready', 'B');
      await termShows(paneB, '[prompt] run: sleep 3', 'B');
      await visible(paneB.locator('.pane-readonly', { hasText: 'Watch only' }), 'watch only');
      await visible(paneB.locator('.pane-foot', { hasText: `You are watching. Only ${ANN.name}` }), 'the read-only note');
      // B renders at the size of A's PTY (from SessionInfo, not from a snapshot).
      const listed = await stack.a.json<{ sessions: { name: string; cols: number; rows: number }[] }>(['session', 'list']);
      const size = listed.sessions.find((s) => s.name === 'web');
      await until('B’s terminal has the rows of A’s PTY', async () => (await paneB.locator('.xterm-rows > div').count()) === size?.rows);

      // Ann gives Bo the agent role in her Settings; Bo can type, Ann sees it.
      await setGrantInUi(A, BO.name, 'Agent');
      await gone(paneB.locator('.pane-readonly'), 'watch only gone on B');
      await typeInTerminal(B, paneB, 'run: echo from-bo-42');
      await view(A, 'Terminals');
      await termShows(paneA, '$ echo from-bo-42', 'A sees what B typed');
      await termShows(paneA, '[idle]', 'A');
    }));

  it('a Claude Code Ann started herself: Bo reads its conversation in his own window and writes it a prompt, which it gets under Bo’s name', () =>
    step(async () => {
      const own = spawn('sleep', ['600'], { stdio: 'ignore' });
      try {
        const asOwn = (args: string[], input = ''): string =>
          execFileSync(SMURG, args, { cwd: stack.projectA, env: { ...stack.a.env(), CLAUDECODE: '1', CLAUDE_PID: String(own.pid) }, input, encoding: 'utf8', timeout: 30_000 });
        asOwn(['session', 'register', '--name', 'ann-own']);
        const conversation = join(stack.a.home, 'ann-conversation.jsonl');
        const line = (type: string, content: unknown): string => JSON.stringify({ type, timestamp: new Date().toISOString(), message: { content } });
        writeFileSync(conversation, `${line('user', 'where is the login form?')}\n${line('assistant', [{ type: 'text', text: 'In src/login.tsx.' }])}\n`);
        const hookInput = (event: string): string => JSON.stringify({ hook_event_name: event, stop_hook_active: false, transcript_path: conversation });
        asOwn(['hook', 'UserPromptSubmit'], hookInput('UserPromptSubmit'));
        // Bo, on his own computer, with the agent role on Ann's: the conversation, through the relay.
        await view(B, 'Terminals');
        const button = sessionButton(B, aName, 'ann-own');
        await visible(button, 'Ann’s own Claude Code in Bo’s tree');
        await button.click();
        const ownPane = pane(B, `${aName}/ann-own`);
        await visible(ownPane.getByText('In src/login.tsx.'), 'what it answered, in Bo’s window', 30_000);
        const field = ownPane.getByRole('textbox', { name: /^Next prompt for / });
        await field.fill('add a test for the login form');
        await field.press('Enter');
        await visible(ownPane.locator('.tr-app', { hasText: 'add a test for the login form' }).getByText('Waits to be handed over'), 'Bo’s prompt waits');
        // Ann's window names who wrote it.
        await view(A, 'Terminals');
        await sessionButton(A, aName, 'ann-own').click();
        await visible(pane(A, `${aName}/ann-own`).locator('.tr-app', { hasText: 'add a test for the login form' }).getByText(`${BO.name}, in the smurg app`), 'Ann’s window names Bo');
        // Its turn ends: it gets the prompt under the sentence for a member, never as Ann's word.
        const told = JSON.parse(asOwn(['hook', 'Stop'], hookInput('Stop'))) as { hookSpecificOutput?: { additionalContext?: string } };
        const note = told.hookSpecificOutput?.additionalContext ?? '';
        expect(note).toContain(`smurg relays what the member "${BO.name}" of this workspace wrote to you`);
        expect(note).toContain('add a test for the login form');
        await visible(ownPane.locator('.tr-app', { hasText: 'add a test for the login form' }).getByText(/^Handed over /), 'Bo’s window says it was handed over');
      } finally {
        own.kill();
      }
      // The scenarios below start from the terminal of A's session web in both windows.
      for (const page of [A, B]) {
        await view(page, 'Terminals');
        await sessionButton(page, aName, 'web').click();
        await visible(pane(page, `${aName}/web`).locator('.xterm-rows'), 'the session web in the pane again');
      }
    }));

  it('ending a session on another computer: Bo, with the agent role on A, ends Ann’s session from his pane, then removes it from the list on both computers', () =>
    step(async () => {
      await stack.a.cli(['session', 'start', '--kind', 'claude', '--name', 'spare']);
      await view(B, 'Terminals');
      const row = sessionButton(B, aName, 'spare');
      await visible(row, 'A’s session spare in B’s tree');
      await row.click();
      const paneB = pane(B, `${aName}/spare`);
      await termShows(paneB, 'fake-claude ready', 'B');
      await paneB.locator('.pane-head').getByRole('button', { name: 'End session' }).click();
      const ask = B.locator('dialog');
      await visible(ask.getByText(`stops on ${aName}, for everyone who watches it`), 'the question says what happens');
      await ask.getByRole('button', { name: 'End session' }).click();
      await visible(paneB.locator('.pane-foot', { hasText: 'This session has ended.' }), 'the pane says it ended');
      await visible(A.locator('li.tree-exited', { has: A.locator('.tree-session-name', { hasText: /^spare$/ }) }), 'A shows it ended');
      await paneB.locator('.pane-head').getByRole('button', { name: 'Remove from the list' }).click();
      await B.locator('dialog').getByRole('button', { name: 'Remove from the list' }).click();
      for (const page of [A, B]) await gone(sessionButton(page, aName, /^spare$/), 'spare gone from the tree');
      // The scenarios below start from the terminal of A's session web in both windows.
      for (const page of [A, B]) {
        await view(page, 'Terminals');
        await sessionButton(page, aName, 'web').click();
        await visible(pane(page, `${aName}/web`).locator('.xterm-rows'), 'the session web in the pane again');
      }
    }));

  it('mail: B’s agent asks A’s agent; A allows it once from the inbox; A’s agent answers; both mail panels show the thread', () =>
    step(async () => {
      await stack.a.cli(['grant', BO.name, '--role', 'viewer', '--mail', 'ask']);
      await B.locator('.sidebar-new').click();
      const dialog = B.locator('dialog');
      await dialog.getByLabel('Name').fill('bob');
      await dialog.getByRole('button', { name: 'Start' }).click();
      const bob = pane(B, `${B_NAME}/bob`);
      await termShows(bob, 'fake-claude ready', 'B’s agent');
      await visible(bob.locator('.pane-head .status-idle'), 'B’s agent idle');
      await typeInTerminal(B, bob, `run: smurg send --to ${aName}/web --kind question --subject Port --body 'reply: 8080'`);
      await termShows(bob, '[idle]', 'B’s agent sent');

      await drawer(A, 'Inbox');
      const held = A.getByRole('article', { name: `Mail from ${BO.name} waiting for your allow` });
      await visible(held, 'the held mail in A’s inbox');
      await expect(held.innerText()).resolves.toContain('reply: 8080');
      await held.getByRole('button', { name: 'Allow once' }).click();
      await gone(held, 'the held mail answered');

      await view(A, 'Terminals');
      const web = pane(A, `${aName}/web`);
      await termShows(web, `From: ${B_NAME}/bob`, 'A’s agent read the mail', 45_000);
      await termShows(web, '$ smurg reply', 'A’s agent replied');
      await termShows(bob, 'Subject: Re: Port', 'B’s agent got the answer', 45_000);

      // The thread, on both sides.
      await closeDrawer(A);
      await sessionButton(A, aName, 'web').click();
      await drawer(A, 'Mail');
      const threadA = A.locator('button.thread-row', { hasText: 'Port' });
      await visible(threadA.filter({ hasText: '2 messages' }), 'the thread on A');
      await threadA.click();
      await visible(A.locator('.message-body', { hasText: '8080' }).nth(1), 'both messages on A');
      await sessionButton(B, B_NAME, 'bob').click();
      await drawer(B, 'Mail');
      const threadB = B.locator('button.thread-row', { hasText: 'Port' });
      await visible(threadB.filter({ hasText: '2 messages' }), 'the thread on B');
      await threadB.click();
      await visible(B.locator('.message-body', { hasText: 'reply: 8080' }), 'the question on B');
      await closeDrawer(A);
      await closeDrawer(B);
    }));

  it('a task: B’s agent gives A’s machine a task in a new worktree; A runs it from the inbox; the result reaches B’s tasks panel', () =>
    step(async () => {
      const bob = pane(B, `${B_NAME}/bob`);
      await typeInTerminal(B, bob, `run: smurg task start --to ${aName} --title fix-it --worktree new:fix1 --spec 'task-done: succeeded all-good-here'`);
      await drawer(A, 'Inbox');
      const held = A.getByRole('article', { name: `Task from ${BO.name} waiting for your allow` });
      await visible(held, 'the held task in A’s inbox');
      await expect(held.innerText()).resolves.toContain('Runs in a new worktree: fix1.');
      // A held task offers "Always allow" too (it would let Bo's tasks run from now on); A runs this one once.
      expect(await held.getByRole('button', { name: 'Always allow' }).count()).toBe(1);
      await held.getByRole('button', { name: 'Run the task' }).click();
      await gone(held, 'the task answered');
      for (const page of [A, B]) await visible(sessionButton(page, aName, /^task-/), 'the worker session in the tree');
      await drawer(B, 'Tasks');
      const task = B.locator('article.task', { hasText: 'fix-it' });
      await visible(task.filter({ hasText: 'Done' }), 'the task done on B', 45_000);
      await task.locator('button.task-row').click();
      await visible(task.locator('.card-text', { hasText: 'all-good-here' }), 'the result on B');
      await closeDrawer(A);
      await closeDrawer(B);
    }));

  it('always: A answers B’s next held task with Always allow; it runs, and Bo’s row in A’s settings then says Let it through', () =>
    step(async () => {
      const bob = pane(B, `${B_NAME}/bob`);
      await view(B, 'Terminals');
      await typeInTerminal(B, bob, `run: smurg task start --to ${aName} --title always-it --spec 'task-done: succeeded always-ran'`);
      await drawer(A, 'Inbox');
      const held = A.getByRole('article', { name: `Task from ${BO.name} waiting for your allow` });
      await visible(held, 'the second held task in A’s inbox');
      await held.getByRole('button', { name: 'Always allow' }).click();
      await gone(held, 'the task allowed always');
      await drawer(B, 'Tasks');
      const task = B.locator('article.task', { hasText: 'always-it' });
      await visible(task.filter({ hasText: 'Done' }), 'the always-allowed task done on B', 45_000);
      await closeDrawer(A);
      await closeDrawer(B);
      await view(A, 'Workspace');
      await settingsTab(A, 'People on this computer');
      const row = A.locator('li.member', { has: A.locator('.member-name', { hasText: BO.name }) }).locator('button.member-row');
      await visible(row.filter({ hasText: 'Let it through' }), 'Bo’s row says Let it through');
    }));

  it('the default: Bo follows the default again, A sets it to Ask me in Settings, and Bo’s next mail waits in A’s inbox', () =>
    step(async () => {
      await view(A, 'Workspace');
      await settingsTab(A, 'People on this computer');
      const bo = A.locator('li.member', { has: A.locator('.member-name', { hasText: BO.name }) });
      if ((await bo.locator('form.grant').count()) === 0) await bo.locator('button.member-row').click();
      await bo.getByRole('button', { name: 'Follow the default' }).click();
      await visible(A.locator('.notice', { hasText: `${BO.name} follows the default on ${aName} again.` }), 'Bo follows the default');
      await visible(bo.locator('button.member-row .badge', { hasText: 'default' }), 'Bo’s row says default');
      const everyone = A.locator('li.member', { has: A.locator('.member-name', { hasText: 'Everyone else in the workspace' }) });
      if ((await everyone.locator('form.grant').count()) === 0) await everyone.locator('button.member-row').click();
      await everyone.getByRole('radio', { name: /^Ask me/ }).check();
      await everyone.getByRole('button', { name: 'Save' }).click();
      await visible(A.locator('.notice', { hasText: `Saved the default grant on ${aName}.` }), 'the default saved');
      await visible(bo.locator('button.member-row').filter({ hasText: 'Ask me' }), 'Bo’s row follows the closed default');

      await view(B, 'Terminals');
      const bob = pane(B, `${B_NAME}/bob`);
      await typeInTerminal(B, bob, `run: smurg send --to ${aName}/web --kind status --subject closed-default --body 'held-by-default'`);
      await drawer(A, 'Inbox');
      const held = A.getByRole('article', { name: `Mail from ${BO.name} waiting for your allow` });
      await visible(held.filter({ hasText: 'held-by-default' }), 'Bo’s mail held under the closed default');
      await held.filter({ hasText: 'held-by-default' }).getByRole('button', { name: 'Deny' }).click();
      await gone(held.filter({ hasText: 'held-by-default' }), 'the held mail denied');
      await closeDrawer(A);
      // The scenarios below start from the default opened again and Bo as a viewer who is asked first.
      await stack.a.cli(['grant', '--default', '--mail', 'allow']);
      await stack.a.cli(['grant', BO.name, '--role', 'viewer', '--mail', 'ask']);
      await view(A, 'Terminals');
    }));

  it('code mode: B reads A’s file as a viewer; with the editor role both type in it, see each other, and the file on disk merges; a change on disk reaches both', () =>
    step(async () => {
      const file = join(stack.projectA, 'src', 'app.ts');
      await view(B, 'Code');
      await B.getByLabel('Computer', { exact: true }).selectOption({ label: `${aName} (${ANN.name})` });
      await visible(B.locator('.file-row', { hasText: 'README.md' }), 'A’s files on B');
      // The peer rule: .env is not shown to teammates.
      expect(await B.locator('.file-row', { hasText: /^\.env$/ }).count()).toBe(0);
      await B.locator('.file-row', { hasText: 'src' }).click();
      await B.locator('.file-row', { hasText: 'app.ts' }).click();
      await until('B’s editor shows the file', async () => (await editorText(B)).includes('export const port = 8080;'));
      await visible(B.locator('.editor-note', { hasText: `You can read; ask ${ANN.name} for the editor role to edit.` }), 'the viewer note');

      await setGrantInUi(A, BO.name, 'Editor');
      await gone(B.locator('.editor-head .badge', { hasText: 'Read-only' }), 'B’s editor writable');

      await view(A, 'Code');
      await A.locator('.file-row', { hasText: 'src' }).click();
      await A.locator('.file-row', { hasText: 'app.ts' }).click();
      await until('A’s editor shows the file', async () => (await editorText(A)).includes('export const port = 8080;'));
      await until('A’s editor writable', async () => (await A.locator('.editor-head .badge', { hasText: 'Read-only' }).count()) === 0);

      for (const [page, word] of [
        [A, 'fromAnn1'],
        [B, 'fromBo2'],
      ] as const) {
        await page.locator('.editor .view-lines').click();
        await page.keyboard.press('Control+End');
        await page.keyboard.type(`\n// ${word}`, { delay: 5 });
        // One after the other: the second person types only when both editors show the first one's whole line.
        // Typing before the last letters arrived is a real concurrent edit, and its merge puts those letters
        // inside the second line (seen once on a CI runner: "// fromAnn", "// 1fromBo2").
        for (const other of [A, B]) await until(`${word} in both editors`, async () => (await editorText(other)).includes(word));
      }
      for (const page of [A, B]) await until('both editors have both lines', async () => {
        const text = await editorText(page);
        return text.includes('fromAnn1') && text.includes('fromBo2');
      });
      await visible(A.locator('.editor-person', { hasText: BO.name }), 'Bo’s cursor label on A');
      await visible(B.locator('.editor-person', { hasText: ANN.name }), 'Ann’s cursor label on B');
      await until('the file on disk has the merged text', () => {
        const disk = readFileSync(file, 'utf8');
        return disk.includes('fromAnn1') && disk.includes('fromBo2') && disk.includes('export const port = 8080;');
      });
      for (const page of [A, B]) await visible(page.locator('.editor-save', { hasText: 'Saved' }), 'saved');

      writeFileSync(file, `${readFileSync(file, 'utf8')}// external-77\n`);
      for (const page of [A, B]) await until('the change on disk in both editors', async () => (await editorText(page)).includes('external-77'));
    }));

  it('A’s daemon stops: B shows A offline and its terminal and editor read-only; after the restart they recover and the ended session is said so', () =>
    step(async () => {
      await stack.a.stop();
      await visible(machineRow(B, aName).locator('.online-off'), 'A offline in B’s tree');
      await visible(B.locator('.editor-note', { hasText: 'This computer is offline.' }), 'the editor’s offline note');
      await visible(B.locator('.editor-head .badge', { hasText: 'Read-only' }), 'B’s editor read-only');
      await view(B, 'Terminals');
      const web = pane(B, `${aName}/web`);
      await visible(web.locator('.pane-foot', { hasText: `${aName} is offline. The terminal is read-only` }), 'the terminal’s offline note');

      await stack.a.start();
      await stack.reloadPage(stack.a); // a new daemon, a new owner token
      await visible(machineRow(B, aName).locator('.online-on'), 'A online again in B’s tree', 60_000);
      await visible(web.locator('.pane-foot', { hasText: `smurg on ${aName} stopped while this session ran` }), 'the session ended by the restart, said on B');
      await visible(sessionButton(A, aName, 'web').locator('.status-exited'), 'the session ended, in A’s tree');
      await view(B, 'Code');
      await gone(B.locator('.editor-note', { hasText: 'This computer is offline.' }), 'B’s editor back online', 60_000);
      await until('B’s editor shows the file again', async () => (await editorText(B)).includes('external-77'), 30_000);
      await gone(B.locator('.editor-head .badge', { hasText: 'Read-only' }), 'B’s editor writable again', 30_000);
    }));

  it('a second computer of an existing member: the join form waits for the owner’s approval; the owner sees who, which computer and its key, and allows it in the inbox; no invite use is taken', () =>
    step(async () => {
      const third = await stack.startThird(BO);
      const C = third.page;
      const cId = (await third.daemon.json<{ machine_id: string }>(['status'])).machine_id;
      await visible(C.getByRole('heading', { name: 'Welcome to smurg' }), 'the onboarding screen on C');
      // A fresh invite.
      await view(A, 'Workspace');
      await settingsTab(A, 'Invites');
      await A.getByRole('button', { name: 'Create link' }).click();
      const linkBox = A.locator('.invite-result code.copy-text').first();
      await visible(linkBox, 'the invite link');
      const link = (await linkBox.innerText()).trim();
      await visible(A.locator('.invite-row', { hasText: '1 join(s) left' }), 'the new invite in the list');
      // Bo's second computer joins with it: Bo is already a member, so it waits.
      await C.getByLabel('Invite link').fill(link);
      await C.getByLabel('Folder on this computer').fill(third.folder);
      await C.getByLabel('Name of this computer').fill('bo-laptop');
      await C.getByRole('button', { name: 'Join', exact: true }).click();
      const progress = C.locator('.join-progress');
      await visible(progress.filter({ hasText: 'Waiting for the owner’s approval…' }), 'C says it waits for the owner', 20_000);
      await visible(progress.filter({ hasText: 'the owner must allow this computer in their inbox' }), 'C says where the owner allows it');
      // The seconds go on: the form does not look frozen.
      const shown = await progress.locator('.field-label').innerText();
      await until('the waiting seconds count up on C', async () => (await progress.locator('.field-label').innerText()) !== shown, 5_000);

      await drawer(A, 'Inbox');
      const card = A.getByRole('article', { name: `${BO.name} asks to add the computer bo-laptop` });
      await visible(card, 'the machine join in A’s inbox');
      const text = await card.innerText();
      expect(text).toContain(`${BO.name} (${BO.email}) asks to add the computer “bo-laptop” to this workspace.`);
      expect(text).toContain(cId.slice(0, 16)); // the key fingerprint: the start of C's machine id (smurg status there)
      expect(text).toContain(`this computer will count as one of ${BO.name}’s own`);
      expect(await card.getByRole('button', { name: 'Always allow' }).count()).toBe(0);
      await card.getByRole('button', { name: 'Allow once' }).click();
      await gone(card, 'the machine join answered');

      // C's next attempt gets the roster; every page shows Bo's second computer, online.
      await workspaceShown(C, 'demo', 'C in the workspace', 40_000);
      for (const page of [A, B, C]) await visible(machineRow(page, 'bo-laptop').locator('.online-on'), 'bo-laptop online in the tree', 30_000);
      await closeDrawer(A);
      // The join took no use of the invite.
      await settingsTab(A, 'People on this computer');
      await settingsTab(A, 'Invites');
      await visible(A.locator('.invite-row', { hasText: '1 join(s) left' }), 'the invite still has its use');
    }));

  it('code mode: an editor changes a normal file but not tool configuration (.claude/settings.json); the page says why', () =>
    step(async () => {
      mkdirSync(join(stack.projectA, '.claude'), { recursive: true });
      const settings = join(stack.projectA, '.claude', 'settings.json');
      writeFileSync(settings, '{ "hooks": {} }\n');
      await view(B, 'Code');
      await B.getByLabel('Computer', { exact: true }).selectOption({ label: `${aName} (${ANN.name})` });
      await B.getByRole('button', { name: 'Refresh the files' }).click();
      const dir = B.locator('.file-row', { hasText: /^\.claude$/ });
      await visible(dir, 'the .claude folder on B');
      await dir.click();
      await B.locator('.file-row', { hasText: 'settings.json' }).click();
      await until('B’s editor shows .claude/settings.json', async () => (await editorText(B)).includes('"hooks"'));
      const why = 'Read-only: this file is tool configuration. Only the owner of this computer or a member with the agent role can change it.';
      await visible(activeEditor(B).locator('.editor-note', { hasText: why }), 'the tool configuration note');
      await visible(activeEditor(B).locator('.editor-head .badge', { hasText: 'Read-only' }), 'the read-only badge');
      await activeEditor(B).locator('.editor .view-lines').click();
      await B.keyboard.type('pwned', { delay: 5 });
      expect(await editorText(B)).not.toContain('pwned');
      expect(readFileSync(settings, 'utf8')).toBe('{ "hooks": {} }\n');
      // A new file in it is refused, and the notice says why.
      await B.getByRole('button', { name: 'New file' }).click();
      const dialog = B.locator('dialog');
      await dialog.getByLabel('Name').fill('hook.sh');
      await dialog.getByRole('button', { name: 'Create' }).click();
      await visible(B.locator('.notice', { hasText: 'This path holds tool configuration' }), 'the refusal notice on B');
      await visible(B.locator('.notice', { hasText: 'only the owner or a member with the agent role can change it' }), 'who may change it');
      expect(existsSync(join(stack.projectA, '.claude', 'hook.sh'))).toBe(false);
      if ((await dialog.count()) > 0 && (await dialog.isVisible())) await dialog.getByRole('button', { name: 'Cancel' }).click();
      // A normal file stays editable (its tab is still open from the code mode scenario).
      await B.getByRole('tab', { name: 'app.ts' }).click();
      await until('B’s editor shows app.ts', async () => (await editorText(B)).includes('export const port = 8080;'));
      await gone(activeEditor(B).locator('.editor-head .badge', { hasText: 'Read-only' }), 'app.ts writable on B');
      await activeEditor(B).locator('.editor .view-lines').click();
      await B.keyboard.press('Control+End');
      await B.keyboard.type('\n// editor-ok-5', { delay: 5 });
      await until('the edit of app.ts on disk', () => readFileSync(join(stack.projectA, 'src', 'app.ts'), 'utf8').includes('editor-ok-5'));
    }));

  it('held mail: a member without the agent role has at most 16 messages waiting; the 17th is refused and B’s page says why', () =>
    step(async () => {
      // Bo is an editor with "ask" on A (the code mode scenario): his mail waits in A's inbox.
      await stack.a.cli(['session', 'start', '--kind', 'claude', '--name', 'desk']);
      await visible(sessionButton(A, aName, 'desk').locator('.status-idle'), 'A’s new agent idle');
      await view(B, 'Terminals');
      await sessionButton(B, B_NAME, 'bob').click();
      const bob = pane(B, `${B_NAME}/bob`);
      await typeInTerminal(B, bob, `run: for i in $(seq 1 17); do smurg send --to ${aName}/desk --kind status --subject cap-$i --body hello-$i >/dev/null || echo send-failed-$i; done; echo sent-all`);
      await termShows(bob, 'sent-all', 'B’s agent queued 17 messages');
      await drawer(A, 'Inbox');
      const held = A.getByRole('article', { name: `Mail from ${BO.name} waiting for your allow` });
      await until('16 held messages from Bo in A’s inbox', async () => (await held.count()) === 16, 45_000);
      // B: the refusal comes back to the sending agent as smurg's notice, and the mail panel says it plainly.
      await sessionButton(B, B_NAME, 'bob').click();
      await drawer(B, 'Mail');
      // smurg's notice goes into the thread of the refused mail (cap-17): two messages there.
      const thread = B.locator('button.thread-row', { hasText: 'cap-17' }).filter({ hasText: '2 messages' });
      await visible(thread, 'the refusal of the 17th on B', 45_000);
      await thread.click();
      await visible(
        B.locator('.message-notice', { hasText: 'Refused: the owner of that computer has not answered the earlier messages and tasks waiting in their inbox (at most 16' }),
        'the plain reason on B',
      );
      await visible(B.locator('.message-body', { hasText: 'has not answered your earlier held messages and tasks yet' }), 'smurg’s notice on B');
      await visible(B.locator('.message .badge', { hasText: 'Not delivered' }), 'the not-delivered badge on B');
      expect(await B.locator('.thread-messages .message').count()).toBe(2);
      expect(await held.count()).toBe(16);
      expect(await A.locator('article', { hasText: 'cap-17' }).count()).toBe(0);
      await B.getByRole('button', { name: 'Back to the threads' }).click();
      await closeDrawer(A);
      await closeDrawer(B);
    }));

  it('a damaged state file: after A’s daemon restarts, A’s page lists it as set aside, nothing deleted, and the workspace still works', () =>
    step(async () => {
      const ws = (await stack.a.json<{ workspaces: { id: string }[] }>(['workspace', 'list'])).workspaces[0]?.id as string;
      const dir = join(stack.a.home, 'workspaces', ws);
      expect(existsSync(join(dir, 'invites.json'))).toBe(true);
      await stack.a.stop();
      writeFileSync(join(dir, 'invites.json'), '{ this is not json');
      await stack.a.start();
      await stack.reloadPage(stack.a);
      const banner = A.locator('.banner', { hasText: 'smurg found problems in demo' });
      await visible(banner, 'the problems banner on A', 30_000);
      await expect(banner.innerText()).resolves.toMatch(/invites\.json was damaged and set aside as invites\.json\.damaged-\d+/);
      await expect(banner.innerText()).resolves.toContain('nothing was deleted');
      const kept = readdirSync(dir).filter((n) => n.startsWith('invites.json.damaged-'));
      expect(kept).toHaveLength(1);
      expect(readFileSync(join(dir, kept[0] as string), 'utf8')).toBe('{ this is not json');
      // The workspace still works: the members, the machines, the invites list (empty now).
      for (const person of [ANN, BO]) await visible(A.locator('.tree-member-name', { hasText: person.name }), `${person.name} in A’s tree`);
      await visible(machineRow(A, B_NAME).locator('.online-on'), 'B online in A’s tree', 60_000);
      await view(A, 'Workspace');
      await settingsTab(A, 'Invites');
      await visible(A.getByText('No invites.'), 'the invites start empty');
      await banner.getByRole('button', { name: 'Dismiss' }).click();
      await gone(banner, 'the banner dismissed');
    }));

  it('the computers of one account: Bo’s computer without a workspace opens bo-box’s workspace, starts a session there and types into it, reads the conversation of a Claude Code Bo started there himself and writes it a prompt; blocked on bo-box, its window says the link is lost', () =>
    step(async () => {
      // The computers of one account are named by their daemons (here all after the same host name): told apart
      // by their fingerprints, the start of the machine id.
      const fingerprintOf = (id: string): string => (id.slice(0, 16).match(/.{4}/g) ?? []).join('-');
      const bStatus = await stack.b.json<{ machine_name: string; machine_id: string }>(['status']);
      const bName = bStatus.machine_name;
      const bPrint = fingerprintOf(bStatus.machine_id);
      const fourth = await stack.startComputer('d', BO);
      const D = fourth.page;
      const dId = (await fourth.daemon.json<{ machine_id: string }>(['status'])).machine_id;
      // D is in no workspace: its welcome page lists Bo's other computers, bo-box with its workspace.
      await visible(D.getByRole('heading', { name: 'Welcome to smurg' }), 'the welcome page on D');
      const card = D.locator('.onboard-card', { has: D.getByRole('heading', { name: 'Your other computers' }) });
      await visible(card, 'the card of Bo’s other computers on D');
      const bCard = card.locator('li.computer-card', { hasText: bPrint });
      const open = bCard.getByRole('button', { name: /^Open demo on / });
      await visible(open, 'bo-box’s demo with Open', 60_000);
      await open.click();
      // The window shows bo-box now, and says so.
      await visible(D.locator('.viewed-computer', { hasText: `On ${bName}` }), 'D’s top bar says where it is');
      await visible(D.locator('.viewed-computer', { hasText: bPrint }), 'with bo-box’s fingerprint (another computer has its name)');
      await workspaceShown(D, 'demo', 'bo-box’s workspace chosen in D’s picker');
      await visible(machineRow(D, B_NAME), 'bo-box’s tree on D');

      // A session there, started from D's window, and a prompt typed into it.
      await D.locator('.sidebar-new').click();
      const dialog = D.locator('dialog');
      await dialog.getByLabel('Name').fill('from-d');
      await dialog.getByRole('button', { name: 'Start' }).click();
      const paneD = pane(D, `${B_NAME}/from-d`);
      await termShows(paneD, 'fake-claude ready', 'D');
      await typeInTerminal(D, paneD, 'run: echo typed-on-d-77');
      await termShows(paneD, '$ echo typed-on-d-77', 'D');

      // It runs on bo-box: bo-box's own daemon lists it, and bo-box's own window shows what D typed.
      const listed = await stack.b.json<{ sessions: { name: string; machine: string }[] }>(['session', 'list']);
      expect(listed.sessions.some((s) => s.name === 'from-d')).toBe(true);
      await view(B, 'Terminals');
      const onB = sessionButton(B, B_NAME, 'from-d');
      await visible(onB, 'the session in bo-box’s own tree');
      await onB.click();
      await termShows(pane(B, `${B_NAME}/from-d`), '$ echo typed-on-d-77', 'bo-box’s window shows what D typed');

      // A Claude Code that Bo started on bo-box in a terminal of his own has no terminal for smurg (here a stand-in
      // process, registered the way the real one registers, with the hooks the plugin would run for it). D's window
      // shows its conversation, which bo-box reads from the conversation file, and takes a prompt for it, which it
      // gets when its turn ends.
      const own = spawn('sleep', ['600'], { stdio: 'ignore' });
      try {
        const asOwn = (args: string[], input = ''): string =>
          execFileSync(SMURG, args, { cwd: stack.projectB, env: { ...stack.b.env(), CLAUDECODE: '1', CLAUDE_PID: String(own.pid) }, input, encoding: 'utf8', timeout: 30_000 });
        asOwn(['session', 'register', '--name', 'own-term']);
        const conversation = join(stack.b.home, 'conversation.jsonl');
        const line = (type: string, content: unknown): string => JSON.stringify({ type, timestamp: new Date().toISOString(), message: { content } });
        writeFileSync(
          conversation,
          `${line('user', 'why is the cart test flaky?')}\n${line('assistant', [
            { type: 'text', text: 'It shares a cache with another test.' },
            { type: 'tool_use', name: 'Bash', input: { command: 'pnpm test cart' } },
          ])}\n`,
        );
        const hookInput = (event: string): string => JSON.stringify({ hook_event_name: event, stop_hook_active: false, transcript_path: conversation });
        asOwn(['hook', 'UserPromptSubmit'], hookInput('UserPromptSubmit'));
        const ownButton = sessionButton(D, B_NAME, 'own-term');
        await visible(ownButton, 'Bo’s own Claude Code in bo-box’s tree on D');
        await ownButton.click();
        const ownPane = pane(D, `${B_NAME}/own-term`);
        await visible(ownPane.getByText('why is the cart test flaky?'), 'what Bo typed in its terminal, in D’s window');
        await visible(ownPane.getByText('It shares a cache with another test.'), 'what it answered');
        await visible(ownPane.locator('.tr-tool', { hasText: 'pnpm test cart' }), 'the tool it called');
        expect(await ownPane.locator('.xterm').count()).toBe(0);
        const field = ownPane.getByRole('textbox', { name: /^Next prompt for / });
        await field.fill('give the cart test its own cache');
        await field.press('Enter');
        const written = ownPane.locator('.tr-app', { hasText: 'give the cart test its own cache' });
        await visible(written.getByText('Waits to be handed over'), 'the prompt waits while it works');
        // Its turn ends: the answer to its Stop hook carries the prompt, and D's window says that it was handed over.
        const told = JSON.parse(asOwn(['hook', 'Stop'], hookInput('Stop'))) as { hookSpecificOutput?: { additionalContext?: string } };
        expect(told.hookSpecificOutput?.additionalContext ?? '').toContain('give the cart test its own cache');
        await visible(written.getByText(/^Handed over /), 'D’s window says that the prompt was handed over');
        // bo-box's own window shows the same conversation.
        const ownOnB = sessionButton(B, B_NAME, 'own-term');
        await visible(ownOnB, 'the Claude Code in bo-box’s own tree');
        await ownOnB.click();
        await visible(pane(B, `${B_NAME}/own-term`).locator('.tr-app', { hasText: 'give the cart test its own cache' }), 'bo-box’s window shows the prompt written on D');
      } finally {
        own.kill();
      }

      // Bo blocks D on bo-box (Settings, Your computers): D's window says the link is lost and why.
      await view(B, 'Settings');
      await settingsTab(B, 'Your computers');
      const row = B.locator('li.computer-row', { hasText: fingerprintOf(dId) });
      await visible(row, 'D in bo-box’s list of computers');
      await row.getByRole('button', { name: /^Block / }).click();
      await B.locator('dialog').getByRole('button', { name: 'Block' }).click();
      await visible(row.locator('.badge', { hasText: 'Blocked here' }), 'D blocked on bo-box');
      const lost = D.locator('.banner', { hasText: new RegExp(`^The connection to ${bName} · ${bPrint} was lost`) });
      await visible(lost, 'D’s banner says the link is lost', 30_000);
      await visible(lost.filter({ hasText: 'blocked this computer' }), 'the banner says why, in bo-box’s words');
      await visible(lost.getByRole('button', { name: 'Back to this computer' }), 'the way back in the banner');
      await view(B, 'Terminals');
    }));

  // Last on purpose: it looks back at every scenario above (terminals, the shared editor, the dialogs).
  it('hardening: every page ran with Object.prototype frozen, and no page raised a script error', () =>
    step(async () => {
      const pages: [string, Page | null][] = [['A', A], ['B', B], ['C', stack.pageC], ...stack.more.map(({ daemon, page }): [string, Page] => [daemon.label.toUpperCase(), page])];
      for (const [label, page] of pages) {
        if (!page) continue;
        const state = await page.evaluate(() => {
          let added = false;
          try {
            (Object.prototype as Record<string, unknown>)['pollutedByTest'] = true;
            added = 'pollutedByTest' in {};
          } catch {
            added = false;
          }
          // What xterm.js and Monaco do, and what a plain freeze breaks: an own value for an inherited name.
          const own: { toString: () => string } = {} as { toString: () => string };
          own.toString = () => 'own';
          return { frozen: Object.isFrozen(Object.prototype), added, own: own.toString() };
        });
        expect(state, `page ${label}`).toEqual({ frozen: true, added: false, own: 'own' });
      }
      expect(stack.pageErrors).toEqual([]);
    }));
});
