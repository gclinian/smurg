import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { setLocale } from '../i18n/i18n.ts';
import { withApp } from '../testing/render.tsx';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { notices } from '../state/notices.ts';
import { InboxPanel } from './InboxPanel.tsx';

const RAVI_MAIL = 'Mail from Ravi waiting for your allow';
/** The held mail about the staging restart (Ravi has two held mails in the demo). */
const staging = (): HTMLElement => screen.getAllByRole('article', { name: RAVI_MAIL }).find((a) => a.textContent?.includes('Staging database')) as HTMLElement;

const answers = (log: { op: string; params: unknown }[]) => log.filter((l) => l.op === 'inbox.answer').map((l) => l.params as { item: string; answer: string });

describe('the inbox', () => {
  it('lists every kind of item', async () => {
    const { renderApp } = await withApp();
    renderApp(<InboxPanel />);
    expect(screen.getAllByRole('article', { name: RAVI_MAIL })).toHaveLength(2);
    expect(screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'Mail for you from Mei' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'A session needs you' })).toBeTruthy();
    expect(screen.getAllByRole('article', { name: 'Mail for an ended session' })).toHaveLength(2);
    expect(screen.getByRole('article', { name: 'Mei asks to add the computer mei-desktop' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'A problem smurg could not solve by itself' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'ian-laptop/review read a question from Mei and did not answer' })).toBeTruthy();
  });

  it('says that an agent here read a question and did not answer, opens its terminal, and is dismissed', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getByRole('article', { name: 'ian-laptop/review read a question from Mei and did not answer' });
    expect(card.textContent).toContain('Question not answered');
    expect(card.textContent).toContain('mei-mbp/checkout (Mei) asked ian-laptop/review, which ended its turn without a reply. It may be asking you in its terminal.');
    expect(within(card).getByRole('heading', { name: 'Is the refund flow ready for my tests?' })).toBeTruthy();
    await user.click(within(card).getByRole('button', { name: 'Open the terminal' }));
    expect(services.ui.get().panes).toEqual([{ machine: 'a1b2c3d4e5f60718293a4b5c6d7e8f90', session: 's_1a00000000000002' }]);
    await user.click(within(card).getByRole('button', { name: 'Dismiss' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_000000000000000a', answer: 'dismiss' }));
  });

  it('Allow once, Always allow and Deny send the matching answer and the item goes', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    await user.click(within(staging()).getByRole('button', { name: 'Always allow' }));
    await waitFor(() => expect(screen.getAllByRole('article', { name: RAVI_MAIL })).toHaveLength(1));
    expect(answers(mock.log)).toEqual([{ workspace: expect.any(String), item: 'i_0000000000000001', answer: 'always' }]);
    // Always allow changed Ravi's grant on this machine.
    await waitFor(() => expect(mock.roster.find((m) => m.name === 'Ravi')?.grant?.mail).toBe('allow'));

    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    // A held task offers "always" too: it lets Ravi's tasks run from now on.
    expect(within(task).getByRole('button', { name: 'Always allow' })).toBeTruthy();
    expect(task.textContent).toContain('Always allow lets Ravi’s tasks run from now on.');
    await user.click(within(task).getByRole('button', { name: 'Deny' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000002', answer: 'deny' }));
    expect(mock.tasks.find((t) => t.id === 't_00000000000000a3')?.state).toBe('refused');
  });

  it('a daemon of an older smurg gets no Always allow on a held task, and the card says how to restart it', async () => {
    const { renderApp } = await withApp(new MockTransport({ older: true }));
    renderApp(<InboxPanel />);
    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    expect(within(task).queryByRole('button', { name: 'Always allow' })).toBeNull();
    expect(within(task).getByRole('button', { name: 'Deny' })).toBeTruthy();
    expect(task.textContent).toContain('The smurg daemon on this computer is an older version. Restart it to use these settings: smurg stop, then smurg setup.');
    expect(task.textContent).not.toContain('Always allow lets');
    // Held mail had "always" in that smurg too.
    expect(within(staging()).getByRole('button', { name: 'Always allow' })).toBeTruthy();
  });

  it('Always allow on a held task runs it and lets mail and tasks from that member through', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    expect(task.textContent).toContain('ravi-linux/infra (Ravi) asks this computer to run a task.');
    await user.click(within(task).getByRole('button', { name: 'Always allow' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000002', answer: 'always' }));
    expect(mock.tasks.find((t) => t.id === 't_00000000000000a3')?.state).toBe('running');
    expect(mock.roster.find((m) => m.name === 'Ravi')?.grant).toEqual({ role: 'viewer', mail: 'allow' });
    await waitFor(() => expect(screen.queryByRole('article', { name: 'Task from Ravi waiting for your allow' })).toBeNull());
  });

  it('a held task for a running agent names that agent', async () => {
    const mock = new MockTransport();
    // A task for a running agent always runs where that agent is (`current`).
    for (const item of mock.inbox) {
      if (item.item.kind === 'held_task') {
        item.item.task.to_agent = { name: 'api', session: 's_1a00000000000001' };
        item.item.task.worktree = 'current';
      }
    }
    const { renderApp } = await withApp(mock);
    renderApp(<InboxPanel />);
    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    expect(task.textContent).toContain('Ravi asks your agent api to do a task. Allowing it gives the task to that agent.');
    expect(task.textContent).not.toContain('starts a new Claude Code session');
    // The agent works where it is: no folder is named.
    expect(task.textContent).not.toContain('Runs in');
  });

  it('a held task for an agent that has exited says that allowing it fails the task, and says so after a click', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    for (const item of mock.inbox) {
      if (item.item.kind === 'held_task') {
        item.item.task.to_agent = { name: 'api', session: 's_1a00000000000001' };
        item.item.task.worktree = 'current';
      }
    }
    for (const list of Object.values(mock.sessions)) for (const s of list) if (s.id === 's_1a00000000000001') s.status = 'exited';
    const { renderApp } = await withApp(mock);
    renderApp(<InboxPanel />);
    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    expect(task.textContent).toContain('Ravi asked your agent api to do a task, but that agent has exited: allowing it fails the task.');
    expect(task.textContent).not.toContain('Allowing it gives the task to that agent.');
    // Deny is the plain answer now.
    expect(within(task).getByRole('button', { name: 'Deny' }).className).toContain('btn-primary');
    expect(within(task).getByRole('button', { name: 'Run the task' }).className).not.toContain('btn-primary');
    await user.click(within(task).getByRole('button', { name: 'Run the task' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000002', answer: 'allow' }));
    expect(mock.tasks.find((t) => t.id === 't_00000000000000a3')?.state).toBe('failed');
    await waitFor(() => expect(notices.get().some((n) => n.tone === 'error' && n.text.includes('your agent api had exited'))).toBe(true));
  });

  it('mail for this person from an agent of theirs that works for another member is not shown as their own', async () => {
    const mock = new MockTransport();
    for (const item of mock.inbox) if (item.item.kind === 'person_mail') item.item.mail.for_member = true;
    const { renderApp } = await withApp(mock);
    renderApp(<InboxPanel />);
    expect(screen.queryByRole('article', { name: 'Mail for you from Mei' })).toBeNull();
    const card = screen.getByRole('article', { name: 'Mail for you from an agent of yours that works for another member' });
    expect(card.textContent).toContain('mei-mbp/checkout, an agent of yours that works for another member, wrote to you: it is that member’s text, not yours.');
  });

  it('answers mail addressed to this person; the reply clears the item without a dismiss', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getByRole('article', { name: 'Mail for you from Mei' });
    await user.click(within(card).getByRole('button', { name: 'Reply' }));
    await user.type(within(card).getByRole('textbox', { name: 'Your reply to mei-mbp/checkout' }), 'Yes, bump it.');
    await user.click(within(card).getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'mail.reply')).toBe(true));
    expect(mock.log.find((l) => l.op === 'mail.reply')?.params).toEqual({ id: 'm_0000000000000004', body: 'Yes, bump it.' });
    await waitFor(() => expect(screen.queryByRole('article', { name: 'Mail for you from Mei' })).toBeNull());
    expect(mock.inbox.some((i) => i.id === 'i_0000000000000003')).toBe(false);
    expect(answers(mock.log).some((a) => a.item === 'i_0000000000000003')).toBe(false);
  });

  it('opens the terminal of a waiting session', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    renderApp(<InboxPanel />);
    await user.click(within(screen.getByRole('article', { name: 'A session needs you' })).getByRole('button', { name: 'Open the terminal' }));
    expect(services.ui.get().panes).toEqual([{ machine: 'a1b2c3d4e5f60718293a4b5c6d7e8f90', session: 's_1a00000000000002' }]);
  });

  it('speaks Traditional Chinese', async () => {
    const { renderApp } = await withApp();
    act(() => setLocale('zh-TW'));
    renderApp(<InboxPanel />);
    expect(screen.getByRole('heading', { name: '收件匣' })).toBeTruthy();
    expect(screen.getAllByRole('button', { name: '允許這次' }).length).toBeGreaterThan(0);
    // A Latin name next to Chinese text gets a space.
    expect(screen.getAllByRole('article', { name: 'Ravi 寄來的郵件，等你允許' })).toHaveLength(2);
    expect(screen.getByRole('article', { name: 'Mei 要求加入電腦 mei-desktop' })).toBeTruthy();
  });

  it('a computer of an existing member: who asks, which computer, its key, what allowing means; allow adds it', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getByRole('article', { name: 'Mei asks to add the computer mei-desktop' });
    expect(card.textContent).toContain('Mei (mei@example.com) asks to add the computer “mei-desktop” to this workspace.');
    expect(within(card).getByText('7d3a91c04be25f68')).toBeTruthy();
    expect(card.textContent).toContain('this computer will count as one of Mei’s own');
    expect(card.textContent).toContain('Arrived with: invite 3f9c2a71…');
    // allow or deny only
    expect(within(card).queryByRole('button', { name: 'Always allow' })).toBeNull();
    expect(within(card).queryByRole('button', { name: 'Dismiss' })).toBeNull();
    await user.click(within(card).getByRole('button', { name: 'Allow once' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000006', answer: 'allow' }));
    expect(mock.roster.find((m) => m.name === 'Mei')?.machines.map((m) => m.name)).toContain('mei-desktop');
  });

  it('denying a computer remembers its key as removed', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getByRole('article', { name: 'Mei asks to add the computer mei-desktop' });
    await user.click(within(card).getByRole('button', { name: 'Deny' }));
    await waitFor(() => expect(mock.removedKeys.map((k) => k.name)).toEqual(['mei-desktop', 'old-box']));
    expect(mock.roster.find((m) => m.name === 'Mei')?.machines.map((m) => m.name)).not.toContain('mei-desktop');
  });

  it('a problem is only dismissed', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getByRole('article', { name: 'A problem smurg could not solve by itself' });
    expect(card.textContent).toContain('The relay refused to register this workspace');
    expect(within(card).queryByRole('button', { name: 'Allow once' })).toBeNull();
    await user.click(within(card).getByRole('button', { name: 'Dismiss' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000007', answer: 'dismiss' }));
  });

  it('a shortened item shows its preview and fetches the whole text with inbox.show', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const card = screen.getAllByRole('article', { name: RAVI_MAIL }).find((a) => a.textContent?.includes('Connection pool')) as HTMLElement;
    expect(card.textContent).toContain('This is the start of a longer text.');
    expect(card.textContent).not.toContain('statement timeout of 5 s');
    await user.click(within(card).getByRole('button', { name: 'Show all' }));
    await waitFor(() => expect(card.textContent).toContain('statement timeout of 5 s'));
    expect(mock.log.find((l) => l.op === 'inbox.show')?.params).toMatchObject({ item: 'i_0000000000000008' });
    expect(within(card).queryByRole('button', { name: 'Show all' })).toBeNull();
  });

  it('mail an agent never read before it ended says so', async () => {
    const { renderApp } = await withApp();
    renderApp(<InboxPanel />);
    const cards = screen.getAllByRole('article', { name: 'Mail for an ended session' });
    const unread = cards.find((c) => c.textContent?.includes('Which branch')) as HTMLElement;
    expect(unread.textContent).toContain('This mail was for ian-laptop/api-old, which ended before it read it.');
    expect(within(unread).getByText('Never read')).toBeTruthy();
  });
});
