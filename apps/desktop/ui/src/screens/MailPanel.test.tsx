import { act, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { M, WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { withApp } from '../testing/render.tsx';
import { MailPanel } from './MailPanel.tsx';

describe('the mail panel', () => {
  it('shows the sender’s email next to the member name, and why a mail was not delivered', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    services.ui.set((s) => ({ ...s, selected: { machine: M.ianLaptop, session: 's_1a00000000000001' } }));
    renderApp(<MailPanel />);
    await user.click(await screen.findByRole('button', { name: /Currency format for JPY/ }));
    const first = screen.getAllByRole('listitem').find((li) => li.textContent?.includes('mei-mbp/checkout')) as HTMLElement;
    expect(first.textContent).toContain('Mei <mei@example.com>');
    await user.click(screen.getByRole('button', { name: 'Back to the threads' }));
    await user.click(screen.getByRole('button', { name: /Not delivered: Retry budget/ }));
    const note = screen.getByRole('note');
    expect(note.textContent).toContain('has not answered the earlier messages and tasks waiting in their inbox');
    expect(within(screen.getByRole('list')).getAllByText('Not delivered').length).toBe(1);
  });

  it('names mail written by an agent of this account that works for another member as such, not as the person’s own', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    const first = mock.mail.find((m) => m.mail.id === 'm_0000000000000001')!;
    first.mail.for_member = true;
    first.from_own = false;
    const { renderApp, services } = await withApp(mock);
    services.ui.set((s) => ({ ...s, selected: { machine: M.ianLaptop, session: 's_1a00000000000001' } }));
    renderApp(<MailPanel />);
    await user.click(await screen.findByRole('button', { name: /Currency format for JPY/ }));
    const item = screen.getAllByRole('listitem').find((li) => li.textContent?.includes('mei-mbp/checkout')) as HTMLElement;
    expect(item.textContent).toContain('an agent of yours that works for another member');
    expect(item.textContent).not.toContain('Mei <mei@example.com>');
  });

  it('says in words that a sent mail waits for the recipient’s allow, until an event says it no longer does', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    services.ui.set((s) => ({ ...s, selected: { machine: M.ianLaptop, session: 's_1a00000000000001' } }));
    renderApp(<MailPanel />);
    const row = await screen.findByRole('button', { name: /Where do the refund docs go\?/ });
    expect(row.textContent).toContain('Waiting for Mei to allow it');
    // Sent by this agent: `read` is the recipient's, so the row is not marked unread.
    expect(row.closest('.thread-unread')).toBeNull();
    // Received and held here: it waits for this person.
    expect((await screen.findByRole('button', { name: /Staging database restarts/ })).textContent).toContain('Waiting for your allow (Inbox)');
    await user.click(row);
    expect(screen.getByRole('note').textContent).toBe('This mail waits in the inbox of the computer’s owner: it reaches mei-mbp/docs once they allow it.');
    const held = services.model.mail.get().find((m) => m.mail.id === 'm_000000000000000b')!;
    act(() => services.model.handle({ event: 'mail', data: { workspace: WORKSPACE.id, session: 's_1a00000000000001', mail: { ...held, held: false } } }));
    expect(screen.queryByRole('note')).toBeNull();
    expect(screen.queryByText('Waiting for Mei to allow it')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Back to the threads' }));
    // The event replaced the mail: one row, no badge.
    const rows = screen.getAllByRole('button', { name: /Where do the refund docs go\?/ });
    expect(rows).toHaveLength(1);
    expect(rows[0]?.textContent).not.toContain('Waiting for');
    expect(services.model.mail.get().filter((m) => m.mail.id === 'm_000000000000000b')).toHaveLength(1);
  });

  it('says that a question was read and not answered yet, by the notice’s subject', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    services.ui.set((s) => ({ ...s, selected: { machine: M.ianLaptop, session: 's_1a00000000000001' } }));
    renderApp(<MailPanel />);
    await screen.findByRole('button', { name: /Currency format for JPY/ });
    const notice = (id: string, subject: string, body: string) => ({
      mail: { id, workspace: WORKSPACE.id, from: 'mei-mbp', from_user: 'u_mei', to: 's_1a00000000000001', kind: 'escalation' as const, subject, body, reply_to: null, thread: null, task: null, created_at: Date.now() },
      from_member: 'Mei',
      from_email: '',
      from_own: false,
      read: false,
      held: false,
      reply_command: '',
    });
    act(() =>
      services.model.handle({
        event: 'mail',
        data: {
          workspace: WORKSPACE.id,
          session: 's_1a00000000000001',
          mail: notice('m_00000000000000n1', 'Not answered yet: Pool size?', 'The agent mei-mbp/docs on mei-mbp read your question m_1 ("Pool size?") and ended its turn without a reply.'),
        },
      }),
    );
    const row = await screen.findByRole('button', { name: /Not answered yet: Pool size\?/ });
    // Written by smurg on that machine, not by a person or an agent.
    expect(row.textContent).toContain('smurg on mei-mbp');
    await user.click(row);
    expect(screen.getByText('Not answered yet')).toBeTruthy();
    expect(screen.getByText('Notice from smurg')).toBeTruthy();
    expect(screen.getByText('smurg on mei-mbp')).toBeTruthy();
    expect(screen.queryByText(/· Mei/)).toBeNull();
    // `to` was the raw session id: shown as the session's address.
    expect(screen.getByText('to ian-laptop/api')).toBeTruthy();
    expect(screen.getByRole('note').textContent).toMatch(/^The agent read the question and ended its turn without a reply/);
    expect(screen.queryByText('Not delivered')).toBeNull();
  });
});
