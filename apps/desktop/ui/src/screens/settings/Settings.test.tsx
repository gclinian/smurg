import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { withApp } from '../../testing/render.tsx';
import { Settings, settingsTab } from './Settings.tsx';

afterEach(() => {
  vi.restoreAllMocks();
  settingsTab.set('grants');
});

describe('settings: invites and removals (the owner’s machine)', () => {
  it('lists the invites, shows the app link, and revokes one', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    settingsTab.set('invites');
    renderApp(<Settings />);
    await screen.findByText('No invites.');
    await user.click(screen.getByRole('button', { name: 'Create link' }));
    await screen.findByText('Link for the smurg app');
    expect(screen.getByText(/^smurg:\/\/relay\.smurg\.ai\/join\//)).toBeTruthy();
    const row = await screen.findByText('1 join(s) left');
    await user.click(within(row.closest('li') as HTMLElement).getByRole('button', { name: 'Revoke' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'invite.revoke')).toBe(true));
    await screen.findByText('No invites.');
  });

  it('removes a member only after a confirmation that says what happens', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const confirm = vi.spyOn(window, 'confirm').mockReturnValueOnce(false).mockReturnValueOnce(true);
    renderApp(<Settings />);
    const first = services.model.roster.get().members.find((m) => !m.you)!;
    const button = await screen.findByRole('button', { name: `Remove ${first.name} from the workspace` });
    await user.click(button);
    expect(confirm.mock.calls[0]?.[0]).toMatch(new RegExp(`Every computer stops talking to them`));
    expect(mock.log.some((l) => l.op === 'member.remove')).toBe(false);
    await user.click(button);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'member.remove')?.params).toMatchObject({ member: first.user_id }));
    await waitFor(() => expect(services.model.roster.get().members.some((m) => m.user_id === first.user_id)).toBe(false));
  });
});
