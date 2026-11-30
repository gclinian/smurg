import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { withApp } from '../../testing/render.tsx';
import { TransportError } from '../../api/transport.ts';
import { notices } from '../../state/notices.ts';
import { JoinSection, Settings, settingsTab } from './Settings.tsx';

/** The texts of the notices the app shows (the Notices list is part of App, not of Settings). */
const said = (text: string): Promise<void> => waitFor(() => expect(notices.get().map((n) => n.text)).toContain(text));

afterEach(() => {
  notices.set([]);
  vi.restoreAllMocks();
  vi.useRealTimers();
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

  it('says how many open invites a member removal revoked', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    const ws = services.model.workspaceId.get() as string;
    await services.model.transport.request('invite.create', { workspace: ws, uses: 2, days: 3 });
    await services.model.transport.request('invite.create', { workspace: ws, uses: 1, days: 3 });
    renderApp(<Settings />);
    await user.click(await screen.findByRole('button', { name: 'Remove Mei from the workspace' }));
    await said('Mei was removed from the workspace, and 2 open invite(s) were revoked with it.');
  });

  it('lists the computers the daemon remembers as removed, also those removed before the app started, and forgives them', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    renderApp(<Settings />);
    // Removed before this window opened: the daemon's `members` answer lists it, with whose it was.
    const old = await screen.findByText(/belonged to Tomás, removed/);
    expect(old.closest('li')?.textContent).toContain('old-box');
    await user.click(screen.getByRole('button', { name: 'Remove ian-desktop' }));
    await said('ian-desktop was removed. smurg remembers its key: forgive it below to let it join again.');
    expect(mock.removedKeys.map((k) => k.name)).toEqual(['ian-desktop', 'old-box']);
    await screen.findByRole('button', { name: 'Forgive ian-desktop' });
    expect(services.model.roster.get().removed.map((k) => k.name)).toEqual(['ian-desktop', 'old-box']);
    await user.click(screen.getByRole('button', { name: 'Forgive ian-desktop' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'machine.forgive')?.params).toMatchObject({ machine: 'a1b2c3d4e5f60718293a4b5c6d7e8f91' }));
    await said('ian-desktop was forgiven: it may join again with an invite.');
    await user.click(screen.getByRole('button', { name: 'Forgive old-box' }));
    await said('old-box was forgiven: it may join again with an invite.');
    expect(mock.removedKeys).toEqual([]);
    await waitFor(() => expect(screen.queryByText('Removed computers')).toBeNull());
  });

  it('the invite form allows what the daemon allows (1 to 90 days)', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    settingsTab.set('invites');
    renderApp(<Settings />);
    expect(await screen.findByText('Days until it expires (1 to 90).')).toBeTruthy();
    const days = screen.getByRole('textbox', { name: 'Days' });
    await user.clear(days);
    await user.type(days, '91');
    expect((screen.getByRole('button', { name: 'Create link' }) as HTMLButtonElement).disabled).toBe(true);
    await user.clear(days);
    await user.type(days, '90');
    await user.click(screen.getByRole('button', { name: 'Create link' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'invite.create')?.params).toMatchObject({ days: 90 }));
  });
});

describe('settings: removed computers on a machine that is not the owner’s', () => {
  it('lists them without a forgive button', async () => {
    const { renderApp, mock, services } = await withApp();
    mock.workspaces[0] = { ...mock.workspaces[0]!, owner: false };
    await services.model.reload();
    renderApp(<Settings />);
    await screen.findByText(/belonged to Tomás, removed/);
    expect(screen.getByText(/The owner removed these computers/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: /^Forgive / })).toBeNull();
  });
});

describe('settings: joining', () => {
  const LINK = 'https://relay.smurg.ai/join/ws_Q2hlY2tvdXRBcHBEZW1vMQ#k=abc&s=def';

  it('while the owner has to approve this computer the form says so and counts the seconds', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    let finish: (v: never) => void = () => {};
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) => (op === 'join' ? new Promise((r) => (finish = r as (v: never) => void)) : original(op as never, params as never))) as typeof mock.request);
    renderApp(<JoinSection />);
    await user.type(screen.getByRole('textbox', { name: 'Invite link' }), LINK);
    await user.type(screen.getByRole('textbox', { name: 'Folder on this computer' }), '/home/me/p');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    await screen.findByText(/^Joining… 0 s$/);
    expect(screen.getByText(/the owner must allow this computer in their inbox/)).toBeTruthy();
    await screen.findByText(/^Waiting for the owner’s approval… [4-9] s$/, undefined, { timeout: 8000 });
    finish({ workspace: { id: 'ws_Q2hlY2tvdXRBcHBEZW1vMQ', name: 'x', folder: '/home/me/p', owner: false, roster_version: 1, online: true } } as never);
    await said('You joined the workspace.');
  }, 15000);

  it('a join the owner did not approve in time is said plainly', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) =>
      op === 'join'
        ? Promise.reject(new TransportError('timeout', "waiting for the owner's approval: pending. Not approved within 100 s; run join again after the owner allowed it"))
        : original(op as never, params as never)) as typeof mock.request);
    renderApp(<JoinSection />);
    await user.type(screen.getByRole('textbox', { name: 'Invite link' }), LINK);
    await user.type(screen.getByRole('textbox', { name: 'Folder on this computer' }), '/home/me/p');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    expect((await screen.findByRole('alert')).textContent).toBe(
      'The owner has not allowed this computer yet (smurg waited about 100 seconds). Ask them to allow it in their inbox, then join again with the same link.',
    );
  });
});
