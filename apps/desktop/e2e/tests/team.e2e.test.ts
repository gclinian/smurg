// The desktop interface against the real daemon, end to end: a dev relay, two daemons (Ann's machine A, Bo's
// machine "bo-box"), the stand-in for Claude Code (smurg-test-claude, scripted by the prompt text), and the built
// interface in headless Chrome, one page per daemon. Every step is a click or a key in a page, and every check is
// on what a page shows (the CLI only sets up a starting state and reads the file on disk).
//
// The scenarios build on each other, in order: the workspace of the first is the one of all the others.
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Locator, Page } from 'playwright-core';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { ANN, BO, Stack, until } from '../src/harness.ts';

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
    for (const [label, page] of [['A', A], ['B', B]] as const) {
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

const view = (page: Page, name: 'Terminals' | 'Code' | 'Settings'): Promise<void> => page.locator('nav.views button', { hasText: name }).click();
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

const machineRow = (page: Page, machine: string): Locator => page.locator('li.tree-machine', { has: page.locator('.tree-machine-name', { hasText: new RegExp(`^${machine}$`) }) });
const sessionButton = (page: Page, machine: string, name: string | RegExp): Locator =>
  machineRow(page, machine).locator('button.tree-session', { has: page.locator('.tree-session-name', { hasText: name }) });

/** The shared editor's text as Monaco renders it. */
const editorText = async (page: Page): Promise<string> => (await page.locator('.editor .view-lines').innerText()).replace(/ /g, ' ');

async function setGrantInUi(page: Page, member: string, role: 'Viewer' | 'Editor' | 'Agent'): Promise<void> {
  await view(page, 'Settings');
  await settingsTab(page, 'People on this computer');
  const item = page.locator('li.member', { has: page.locator('.member-name', { hasText: member }) });
  if ((await item.locator('form.grant').count()) === 0) await item.locator('button.member-row').click();
  await item.getByRole('radio', { name: new RegExp(`^${role}`) }).check();
  await item.getByRole('button', { name: 'Save' }).click();
  await visible(page.locator('.notice', { hasText: `Saved what ${member} may do` }), `the grant of ${member} saved`);
}

// ---- the scenarios ----------------------------------------------------------------------------------------------

describe('the desktop interface against two real daemons', () => {
  it('onboarding: a fresh daemon shows the welcome; after create, invite and join both pages show the same members and machines, online', () =>
    step(async () => {
      for (const page of [A, B]) await visible(page.getByRole('heading', { name: 'Welcome to smurg' }), 'the onboarding screen');
      // Ann creates the workspace in her project folder.
      await A.getByLabel('Project folder').fill(stack.projectA);
      await A.getByLabel('Name', { exact: true }).fill('demo');
      await A.getByRole('button', { name: 'Create workspace' }).click();
      await visible(A.locator('.ws-name', { hasText: 'demo' }), 'the workspace in A’s sidebar');
      // An invite from the Settings, listed there.
      await view(A, 'Settings');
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
      await gone(fresh, 'the revoked invite');
      expect(await A.locator('.invite-row').count()).toBe(1);
    }));

  it('a Claude session: started from the dialog, a typed prompt runs a turn; B watches read-only, then types with the agent role', () =>
    step(async () => {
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
      expect(await held.getByRole('button', { name: 'Always allow' }).count()).toBe(0);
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

  it('code mode: B reads A’s file as a viewer; with the editor role both type in it, see each other, and the file on disk merges; a change on disk reaches both', () =>
    step(async () => {
      const file = join(stack.projectA, 'src', 'app.ts');
      await view(B, 'Code');
      await B.getByLabel('Computer').selectOption({ label: `${aName} (${ANN.name})` });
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
});
