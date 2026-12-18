import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { withApp } from '../../testing/render.tsx';
import { TransportError } from '../../api/transport.ts';
import { notices } from '../../state/notices.ts';
import { JoinSection, Settings, settingsTab } from './Settings.tsx';

const said = (text: string): Promise<void> => waitFor(() => expect(notices.get().map((n) => n.text)).toContain(text));

afterEach(() => {
  notices.set([]);
  vi.restoreAllMocks();
  vi.useRealTimers();
  settingsTab.set('account');
});

describe('settings: the person’s own', () => {
  it('has the account, the computers, the language and joining, and nothing of a workspace', async () => {
    const user = userEvent.setup();
    const { renderApp } = await withApp();
    renderApp(<Settings />);
    const nav = screen.getByRole('navigation', { name: 'Settings' });
    expect([...nav.querySelectorAll('.settings-tab')].map((b) => b.textContent)).toEqual(['Account', 'Your computers', 'Language and look', 'Join a workspace']);
    expect(screen.getByRole('heading', { name: 'Account' })).toBeTruthy();
    expect(screen.getByText('Permissions and invites belong to a workspace: open one, then press the button beside its name.')).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Language and look' }));
    expect(screen.getByLabelText('Language')).toBeTruthy();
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
