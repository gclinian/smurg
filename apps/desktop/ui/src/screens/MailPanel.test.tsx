import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { M } from '../api/mock/fixtures.ts';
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
});
