import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { setLocale } from '../i18n/i18n.ts';
import { withApp } from '../testing/render.tsx';
import { InboxPanel } from './InboxPanel.tsx';

const answers = (log: { op: string; params: unknown }[]) => log.filter((l) => l.op === 'inbox.answer').map((l) => l.params as { item: string; answer: string });

describe('the inbox', () => {
  it('lists every kind of item', async () => {
    const { renderApp } = await withApp();
    renderApp(<InboxPanel />);
    expect(screen.getByRole('article', { name: 'Mail from Ravi waiting for your allow' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'Mail for you from Mei' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'A session needs you' })).toBeTruthy();
    expect(screen.getByRole('article', { name: 'A result for an ended session' })).toBeTruthy();
  });

  it('Allow once, Always allow and Deny send the matching answer and the item goes', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<InboxPanel />);
    const mail = screen.getByRole('article', { name: 'Mail from Ravi waiting for your allow' });
    await user.click(within(mail).getByRole('button', { name: 'Always allow' }));
    await waitFor(() => expect(screen.queryByRole('article', { name: 'Mail from Ravi waiting for your allow' })).toBeNull());
    expect(answers(mock.log)).toEqual([{ workspace: expect.any(String), item: 'i_0000000000000001', answer: 'always' }]);
    // Always allow changed Ravi's grant on this machine.
    await waitFor(() => expect(mock.roster.find((m) => m.name === 'Ravi')?.grant?.mail).toBe('allow'));

    const task = screen.getByRole('article', { name: 'Task from Ravi waiting for your allow' });
    // A held task offers no "always": a task from someone without the agent role always asks.
    expect(within(task).queryByRole('button', { name: 'Always allow' })).toBeNull();
    await user.click(within(task).getByRole('button', { name: 'Deny' }));
    await waitFor(() => expect(answers(mock.log).at(-1)).toMatchObject({ item: 'i_0000000000000002', answer: 'deny' }));
    expect(mock.tasks.find((t) => t.id === 't_00000000000000a3')?.state).toBe('refused');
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
    await user.click(screen.getByRole('button', { name: 'Open the terminal' }));
    expect(services.ui.get().panes).toEqual([{ machine: 'a1b2c3d4e5f60718293a4b5c6d7e8f90', session: 's_1a00000000000002' }]);
  });

  it('speaks Traditional Chinese', async () => {
    const { renderApp } = await withApp();
    act(() => setLocale('zh-TW'));
    renderApp(<InboxPanel />);
    expect(screen.getByRole('heading', { name: '收件匣' })).toBeTruthy();
    expect(screen.getAllByRole('button', { name: '允許這次' }).length).toBeGreaterThan(0);
    // A Latin name next to Chinese text gets a space.
    expect(screen.getByRole('article', { name: 'Ravi 寄來的郵件，等你允許' })).toBeTruthy();
  });
});
