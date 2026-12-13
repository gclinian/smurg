import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { withApp } from '../../testing/render.tsx';
import { MockTransport } from '../../api/mock/mock-transport.ts';
import { TransportError } from '../../api/transport.ts';
import { notices } from '../../state/notices.ts';
import { JoinSection, Settings, settingsTab } from './Settings.tsx';

/** The texts of the notices the app shows (the Notices list is part of App, not of Settings). */
/** Answers the app's confirmation dialog (ui/confirm.tsx) with one of its buttons. */
async function answer(user: ReturnType<typeof userEvent.setup>, title: RegExp, button: string): Promise<void> {
  const ask = await screen.findByRole('dialog', { name: title });
  await user.click(within(ask).getByRole('button', { name: button }));
}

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
    settingsTab.set('invites');
    renderApp(<Settings />);
    await screen.findByText('No invites.');
    await user.click(screen.getByRole('button', { name: 'Create link' }));
    await screen.findByText('Link for the smurg app');
    expect(screen.getByText(/^smurg:\/\/relay\.smurg\.ai\/join\//)).toBeTruthy();
    const row = await screen.findByText('1 join(s) left');
    await user.click(within(row.closest('li') as HTMLElement).getByRole('button', { name: 'Revoke' }));
    await answer(user, /^Revoke the invite/, 'Revoke');
    await waitFor(() => expect(mock.log.some((l) => l.op === 'invite.revoke')).toBe(true));
    await screen.findByText('No invites.');
  });

  it('removes a member only after a confirmation that says what happens', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Settings />);
    const first = services.model.roster.get().members.find((m) => !m.you)!;
    const button = await screen.findByRole('button', { name: `Remove ${first.name} from the workspace` });
    await user.click(button);
    const ask = await screen.findByRole('dialog', { name: new RegExp(`^Remove ${first.name} from `) });
    expect(ask.textContent).toMatch(/Every computer stops talking to them/);
    // Destructive: the focus starts on Cancel, so Enter does not remove anyone.
    expect(document.activeElement).toBe(within(ask).getByRole('button', { name: 'Cancel' }));
    await user.keyboard('{Enter}');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(mock.log.some((l) => l.op === 'member.remove')).toBe(false);
    await user.click(button);
    await answer(user, new RegExp(`^Remove ${first.name} from `), `Remove ${first.name}`);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'member.remove')?.params).toMatchObject({ member: first.user_id }));
    await waitFor(() => expect(services.model.roster.get().members.some((m) => m.user_id === first.user_id)).toBe(false));
  });

  it('says how many open invites a member removal revoked', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    const ws = services.model.workspaceId.get() as string;
    await services.model.transport.request('invite.create', { workspace: ws, uses: 2, days: 3 });
    await services.model.transport.request('invite.create', { workspace: ws, uses: 1, days: 3 });
    renderApp(<Settings />);
    await user.click(await screen.findByRole('button', { name: 'Remove Mei from the workspace' }));
    await answer(user, /^Remove Mei from /, 'Remove Mei');
    await said('Mei was removed from the workspace, and 2 open invite(s) were revoked with it.');
  });

  it('lists the computers the daemon remembers as removed, also those removed before the app started, and forgives them', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Settings />);
    // Removed before this window opened: the daemon's `members` answer lists it, with whose it was.
    const old = await screen.findByText(/belonged to Tomás, removed/);
    expect(old.closest('li')?.textContent).toContain('old-box');
    await user.click(screen.getByRole('button', { name: 'Remove ian-desktop' }));
    await answer(user, /^Remove the computer ian-desktop/, 'Remove ian-desktop');
    await said('ian-desktop was removed. smurg remembers its key: to let it join again, use the button below.');
    expect(mock.removedKeys.map((k) => k.name)).toEqual(['ian-desktop', 'old-box']);
    await screen.findByRole('button', { name: 'Let ian-desktop join again' });
    expect(services.model.roster.get().removed.map((k) => k.name)).toEqual(['ian-desktop', 'old-box']);
    await user.click(screen.getByRole('button', { name: 'Let ian-desktop join again' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'machine.forgive')?.params).toMatchObject({ machine: 'a1b2c3d4e5f60718293a4b5c6d7e8f91' }));
    await said('ian-desktop may join again with an invite.');
    await user.click(screen.getByRole('button', { name: 'Let old-box join again' }));
    await said('old-box may join again with an invite.');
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

describe('settings: the default grant', () => {
  it('shows everyone else first, agent out of the box, closes it with viewer, and marks members who follow it', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Settings />);
    const rows = screen.getAllByRole('button', { expanded: false }).filter((b) => b.classList.contains('member-row'));
    expect(rows[0]?.textContent).toContain('Everyone else in the workspace');
    expect(rows[0]?.textContent).toContain('Let it through');
    // Sofia has no grant of her own: her row says "default"; Ravi has his own.
    const sofia = screen.getByText('Sofia').closest('button') as HTMLElement;
    expect(within(sofia).getByText('default')).toBeTruthy();
    const ravi = screen.getByText('Ravi').closest('button') as HTMLElement;
    expect(within(ravi).queryByText('default')).toBeNull();

    await user.click(rows[0] as HTMLElement);
    const form = screen.getByRole('form', { name: 'Default grant on ian-laptop' });
    expect(screen.getByText(/Members you did not set a grant for get this on ian-laptop, in every workspace/)).toBeTruthy();
    const roles = within(form).getByRole('group', { name: 'What everyone else may do here' });
    expect(within(roles).getByRole('radio', { name: /Agent/ })).toHaveProperty('checked', true);
    expect(within(roles).getByText(/Invite only people you would let use this computer as you/)).toBeTruthy();
    const mail = within(form).getByRole('group', { name: 'Mail and tasks from everyone else and their agents' });
    expect(within(mail).getByRole('radio', { name: /Let it through/ })).toHaveProperty('checked', true);
    await user.click(within(roles).getByRole('radio', { name: /Viewer/ }));
    await user.click(within(mail).getByRole('radio', { name: /Ask me/ }));
    await user.click(within(form).getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(mock.log.find((l) => l.op === 'grant.default')?.params).toEqual({ role: 'viewer', mail: 'ask' }));
    await said('Saved the default grant on ian-laptop.');
    expect(services.model.roster.get().members.find((m) => m.name === 'Sofia')?.grant).toEqual({ role: 'viewer', mail: 'ask' });
  });

  it('shows a default another window or the command just changed', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp();
    renderApp(<Settings />);
    const row = screen.getByText('Everyone else in the workspace').closest('button') as HTMLElement;
    await user.click(row);
    const mail = screen.getByRole('group', { name: 'Mail and tasks from everyone else and their agents' });
    await act(async () => {
      await mock.request('grant.default', { mail: 'ask' });
    });
    await waitFor(() => expect(within(mail).getByRole('radio', { name: /Ask me/ })).toHaveProperty('checked', true));
    expect(row.textContent).toContain('Ask me');
  });
});

describe('settings: the agents on this computer', () => {
  it('turns the sharing of conversations with other members off; a daemon before 0.9.3 shows no such switch', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const view = renderApp(<Settings />);
    const share = screen.getByRole('switch', { name: 'Let other members read the conversations of the agents you start in your own terminals' });
    expect(share).toHaveProperty('checked', true);
    await user.click(share);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'settings.set')?.params).toEqual({ share_conversations: false }));
    await waitFor(() => expect(share).toHaveProperty('checked', false));
    expect(services.model.status.get()?.share_conversations).toBe(false);
    expect(mock.shareConversations).toBe(false);
    view.unmount();
    const old = await withApp(new MockTransport({ api4: true }));
    old.renderApp(<Settings />);
    expect(screen.getByText('Agents on ian-laptop')).toBeTruthy();
    expect(screen.queryByRole('switch', { name: /read the conversations/ })).toBeNull();
  });

  it('turns self-registration and the approval of messages off and on', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Settings />);
    expect(screen.getByText('Agents on ian-laptop')).toBeTruthy();
    const auto = screen.getByRole('switch', { name: 'A Claude Code, Codex or Antigravity opened in a workspace folder becomes an agent by itself' });
    const approve = screen.getByRole('switch', { name: 'Let agents send their messages without asking' });
    expect(screen.getByText(/Commands that change who is trusted always ask/)).toBeTruthy();
    expect(auto).toHaveProperty('checked', true);
    expect(approve).toHaveProperty('checked', true);
    await user.click(approve);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'settings.set')?.params).toEqual({ approve_messages: false }));
    await waitFor(() => expect(approve).toHaveProperty('checked', false));
    expect(services.model.status.get()?.approve_messages).toBe(false);
    expect(mock.approveMessages).toBe(false);
    await user.click(auto);
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'settings.set').at(-1)?.params).toEqual({ auto_register: false }));
    await waitFor(() => expect(auto).toHaveProperty('checked', false));
    await user.click(approve);
    await waitFor(() => expect(approve).toHaveProperty('checked', true));
    expect(mock.approveMessages).toBe(true);
    expect(mock.autoRegister).toBe(false);
  });

  it('sets the agent for new sessions and tasks: automatic or one of the agents found', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp(new MockTransport({ agents: ['codex', 'antigravity'] }));
    renderApp(<Settings />);
    const select = screen.getByRole('combobox', { name: 'Agent for new sessions and tasks' }) as HTMLSelectElement;
    expect([...select.options].map((o) => o.text)).toEqual(['Automatic (Codex, the first found)', 'Codex', 'Antigravity']);
    expect(select.value).toBe('');
    await user.selectOptions(select, 'Antigravity');
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'settings.set').at(-1)?.params).toEqual({ default_agent: 'antigravity' }));
    await waitFor(() => expect(services.model.status.get()?.default_agent).toBe('antigravity'));
    expect(select.value).toBe('antigravity');
    // Back to automatic: the first agent found is the default again.
    await user.selectOptions(select, 'Automatic (Codex, the first found)');
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'settings.set').at(-1)?.params).toEqual({ default_agent_auto: true }));
    await waitFor(() => expect(services.model.status.get()?.default_agent).toBeUndefined());
    expect(select.value).toBe('');
  });

  it('shows no agent choice for a daemon that runs only Claude Code', async () => {
    const { renderApp } = await withApp(new MockTransport({ api3: true }));
    renderApp(<Settings />);
    expect(screen.getByText('Agents on ian-laptop')).toBeTruthy();
    expect(screen.queryByRole('combobox', { name: 'Agent for new sessions and tasks' })).toBeNull();
  });
});

describe('settings: a refused change keeps the old value', () => {
  it('a refused settings.set says why and leaves the switch as it was', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) =>
      op === 'settings.set' ? Promise.reject(new TransportError('io', 'config.json could not be written')) : original(op as never, params as never)) as typeof mock.request);
    renderApp(<Settings />);
    const approve = screen.getByRole('switch', { name: 'Let agents send their messages without asking' });
    await user.click(approve);
    await said('Could not change the setting: config.json could not be written');
    expect(approve).toHaveProperty('checked', true);
    expect(services.model.status.get()?.approve_messages).toBe(true);
    expect(mock.approveMessages).toBe(true);
  });

  it('a refused grant.default says why and keeps the default as it was', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) =>
      op === 'grant.default' ? Promise.reject(new TransportError('io', 'config.json could not be written')) : original(op as never, params as never)) as typeof mock.request);
    renderApp(<Settings />);
    const row = screen.getByText('Everyone else in the workspace').closest('button') as HTMLElement;
    await user.click(row);
    const mail = screen.getByRole('group', { name: 'Mail and tasks from everyone else and their agents' });
    await user.click(within(mail).getByRole('radio', { name: /Ask me/ }));
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await said('Could not save: config.json could not be written');
    expect(services.model.roster.get().defaultGrant).toEqual({ role: 'agent', mail: 'allow' });
    expect(row.textContent).toContain('Let it through');
    expect(services.model.roster.get().members.find((m) => m.name === 'Sofia')?.grant).toEqual({ role: 'agent', mail: 'allow' });
  });
});

describe('settings: a daemon of an older smurg', () => {
  it('shows no default grant and no switches, guesses no default, and says how to restart the daemon', async () => {
    const { renderApp, services } = await withApp(new MockTransport({ older: true }));
    renderApp(<Settings />);
    expect(screen.getByText('The smurg daemon on this computer is an older version. Restart it to use these settings: smurg stop, then smurg setup.')).toBeTruthy();
    expect(screen.queryByText('Everyone else in the workspace')).toBeNull();
    expect(screen.queryByRole('switch')).toBeNull();
    expect(screen.queryByText('Agents on ian-laptop')).toBeNull();
    expect(services.model.roster.get().defaultGrant).toBeNull();
    // Members keep their rows with the grant that daemon gives them, and none is marked as following a default.
    const sofia = screen.getByText('Sofia').closest('button') as HTMLElement;
    expect(within(sofia).queryByText('default')).toBeNull();
    expect(sofia.textContent).toContain('Ask me');
  });
});

describe('settings: what changed elsewhere, and a member’s only computer', () => {
  it('reads the invites again when the roster changes (someone joined with one)', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    settingsTab.set('invites');
    renderApp(<Settings />);
    await screen.findByText('No invites.');
    await user.click(screen.getByRole('button', { name: 'Create link' }));
    await screen.findByText('1 join(s) left');
    // Someone joins with it: the invite is used up, and the roster changes (no event is about invites).
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation((async (op: string, params: unknown) => {
      const result = await original(op as never, params as never);
      if (op !== 'invite.list') return result;
      const { invites } = result as { invites: { uses_left: number; spent: boolean }[] };
      return { invites: invites.map((i) => ({ ...i, uses_left: 0, spent: true })) };
    }) as typeof mock.request);
    const r = services.model.roster.get();
    act(() => services.model.setRoster({ roster_version: r.version + 1, members: [...r.members], removed_machines: [...r.removed] }));
    await screen.findByText('Used up or expired');
    expect(screen.queryByText('1 join(s) left')).toBeNull();
    // The link just made says so too, instead of how many it admits.
    expect(screen.getByText('Used up or expired: this link no longer works.')).toBeTruthy();
  });

  it('offers to remove a member’s only computer, which keeps the member', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Settings />);
    const ravi = services.model.roster.get().members.find((m) => m.name === 'Ravi')!;
    expect(ravi.machines).toHaveLength(1);
    const machine = ravi.machines[0]!;
    await user.click(await screen.findByRole('button', { name: /^Ravi/ }));
    await user.click(await screen.findByRole('button', { name: `Remove ${machine.name}` }));
    await answer(user, new RegExp(`^Remove the computer ${machine.name}`), `Remove ${machine.name}`);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'machine.remove')?.params).toMatchObject({ machine: machine.machine_id }));
    await waitFor(() => expect(services.model.roster.get().members.find((m) => m.name === 'Ravi')?.machines).toEqual([]));
    // Removing the member now says that Ravi has no computer in the workspace (not "their computers (none)").
    await user.click(screen.getByRole('button', { name: 'Remove Ravi from the workspace' }));
    const ask = await screen.findByRole('dialog', { name: /^Remove Ravi from / });
    expect(ask.textContent).toContain('Ravi has no computer in the workspace now.');
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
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
    expect(screen.queryByRole('button', { name: /join again$/ })).toBeNull();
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
