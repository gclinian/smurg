// The hosted page's own screens on the mock: the login and the sign-up, the home, the account's menu, and the way
// around a workspace (the way back at the top left, the top bar's toggles).
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { AccountMenu, initials } from '../app/AccountMenu.tsx';
import { App } from '../app/App.tsx';
import { WORKSPACE } from '../api/mock/fixtures.ts';
import { withApp } from '../testing/render.tsx';
import { Home } from './Home.tsx';
import { agentPrompt, promptText } from './create-steps.ts';
import { hadWorkspaces, homeOpen, pendingJoin } from './home-state.ts';
import { Login } from './Login.tsx';

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  pendingJoin.set(null);
  homeOpen.set(false);
  localStorage.removeItem('smurg.home.workspaces');
  window.history.replaceState(null, '', '/');
});

describe('the login', () => {
  it('logs in and signs up with the same step, and says which it is', async () => {
    const user = userEvent.setup();
    render(<Login relay="https://relay.example" joining={false} />);
    expect(screen.getByRole('heading', { name: 'Log in to smurg' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Sign up' }));
    expect(screen.getByRole('heading', { name: 'Create your smurg account' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Continue with Google' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Log in' }));
    expect(screen.getByRole('heading', { name: 'Log in to smurg' })).toBeTruthy();
  });

  it('opens as the sign-up when the site sent the person to make an account', () => {
    render(<Login relay="https://relay.example" joining={false} signup />);
    expect(screen.getByRole('heading', { name: 'Create your smurg account' })).toBeTruthy();
  });

  it('goes to the relay and comes back to the bare page, without the sign-up mark', async () => {
    const user = userEvent.setup();
    const assign = vi.fn();
    vi.stubGlobal('location', { origin: 'https://web.example', search: '?signup&relay=x', assign });
    render(<Login relay="https://relay.example" joining signup />);
    expect(screen.getByRole('heading', { name: 'Log in to join the workspace' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Continue with Google' }));
    expect(assign).toHaveBeenCalledWith(`https://relay.example/auth/web?return_to=${encodeURIComponent('https://web.example/?relay=x')}&notice=1`);
  });

  it('says that the address is kept, beside the policy: the relay keeps it on that word', () => {
    render(<Login relay="https://relay.example" joining={false} />);
    expect(screen.getByText(/By continuing you agree to the privacy policy\..*keeps them to write to you/)).toBeTruthy();
    expect(screen.getAllByRole('link', { name: 'Privacy' })[0]?.getAttribute('href')).toBe('https://smurg.ai/privacy/');
  });
});

describe('the home of the hosted page', () => {
  it('asks for a workspace by its code, shows the wait, and takes the wait back', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp(new MockTransport({ empty: true, web: true }));
    renderApp(<Home />);
    expect(screen.getByRole('heading', { name: 'Welcome, Ian' })).toBeTruthy();
    const ask = screen.getByRole('button', { name: 'Ask to join' });
    expect((ask as HTMLButtonElement).disabled).toBe(true);
    await user.type(screen.getByLabelText('Workspace code or id'), 'nope');
    await user.click(ask);
    expect((await screen.findByRole('alert')).textContent).not.toBe('');
    await user.clear(screen.getByLabelText('Workspace code or id'));
    await user.type(screen.getByLabelText('Workspace code or id'), 'ABCD-EFGH');
    await user.click(ask);
    const waiting = (await screen.findByText('Waiting for the owner to let you in')).closest('li') as HTMLElement;
    expect(within(waiting).getByText('design-system')).toBeTruthy();
    await user.click(within(waiting).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByText('Waiting for the owner to let you in')).toBeNull());
    expect(mock.joins).toEqual([]);
  });

  it('only shows a code that came with the address: the person presses the button', async () => {
    pendingJoin.set('WXYZ-2345');
    const { renderApp, mock } = await withApp(new MockTransport({ empty: true, web: true }));
    renderApp(<Home />);
    expect((screen.getByLabelText('Workspace code or id') as HTMLInputElement).value).toBe('WXYZ-2345');
    expect(screen.getByText(/Go on only if you know who sent it/)).toBeTruthy();
    expect(mock.log.some((line) => line.op === 'join.start')).toBe(false);
  });

  it('says how to connect a computer, with lines that can be copied', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } });
    const { renderApp } = await withApp(new MockTransport({ empty: true, web: true }));
    renderApp(<Home />);
    const computers = screen.getByText('Your computers').closest('details') as HTMLElement;
    await user.click(within(computers).getByRole('button', { name: 'Copy: smurg setup' }));
    expect(writeText).toHaveBeenCalledWith('smurg setup');
  });
});

describe('create a workspace, at the top of the home', () => {
  const head = (): HTMLElement => screen.getByRole('button', { name: /^Create a workspace/ });

  it('a browser that never listed a workspace sees the steps: one prompt for the agent, copied whole', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } });
    const mock = new MockTransport({ empty: true, web: true });
    mock.computers.clear();
    const { renderApp } = await withApp(mock);
    renderApp(<Home />);
    expect(head().getAttribute('aria-expanded')).toBe('true');
    // It is the first block of the page, before joining one.
    const blocks = [...document.querySelectorAll('.home > section')].map((s) => s.getAttribute('aria-labelledby'));
    expect(blocks.slice(0, 2)).toEqual(['home-create-title', 'home-join-title']);
    // Without a computer of the account there is nowhere for the page to make one itself.
    expect(screen.getAllByRole('radio', { name: /agent|terminal|computer/ }).map((r) => r.closest('label')?.textContent)).toEqual(['Ask your agent', 'In a terminal']);
    await user.click(screen.getByRole('button', { name: 'Copy prompt' }));
    expect(writeText).toHaveBeenLastCalledWith(promptText(agentPrompt('unix')));
    await user.click(screen.getByRole('radio', { name: 'Windows' }));
    await user.click(screen.getByRole('button', { name: 'Copy prompt' }));
    expect(writeText).toHaveBeenLastCalledWith(promptText(agentPrompt('windows')));
  });

  it('the commands for a terminal are four lines, each copied by itself, for the system chosen', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } });
    const { renderApp } = await withApp(new MockTransport({ empty: true, web: true }));
    renderApp(<Home />);
    await user.click(screen.getByRole('radio', { name: 'In a terminal' }));
    const block = head().closest('section') as HTMLElement;
    const lines = (): (string | null)[] => [...block.querySelectorAll('.command-text')].map((c) => c.textContent);
    expect(lines()).toEqual(['curl -fsSL https://smurg.ai/install.sh | sh', 'smurg setup', 'smurg workspace create .', 'smurg code']);
    await user.click(within(block).getByRole('radio', { name: 'Windows' }));
    expect(lines()[0]).toBe('irm https://smurg.ai/install.ps1 | iex');
    await user.click(within(block).getByRole('button', { name: 'Copy: smurg workspace create .' }));
    expect(writeText).toHaveBeenLastCalledWith('smurg workspace create .');
  });

  it('is folded to one line when the account has workspaces, and remembers that for the next visit', async () => {
    const user = userEvent.setup();
    const { renderWindow } = await withApp(twoComputers());
    homeOpen.set(true);
    renderWindow(<Home />);
    await waitFor(() => expect(head().getAttribute('aria-expanded')).toBe('false'));
    expect(screen.queryByRole('radio', { name: 'Ask your agent' })).toBeNull();
    expect(hadWorkspaces()).toBe(true);
    await user.click(head());
    expect(head().getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByRole('radio', { name: 'Ask your agent' })).toBeTruthy();
  });

  it('on a connected computer the page makes the workspace there and opens it', async () => {
    const user = userEvent.setup();
    const host = twoComputers();
    const { renderWindow, views } = await withApp(host);
    homeOpen.set(true);
    renderWindow(<Home />);
    await user.click(head());
    await user.click(screen.getByRole('radio', { name: 'On a connected computer' }));
    // Only the computers that let the page in now: new-mini waits for approval.
    const computer = screen.getByRole('combobox', { name: 'Computer' }) as HTMLSelectElement;
    expect([...computer.options].map((o) => o.textContent)).toEqual(['ian-server', 'ian-studio']);
    const create = screen.getByRole('button', { name: 'Create workspace' }) as HTMLButtonElement;
    expect(create.disabled).toBe(true);
    await user.type(screen.getByRole('textbox', { name: 'Project folder on that computer' }), 'src/shop');
    expect(screen.getByText('Give the full path, starting with /.')).toBeTruthy();
    expect(create.disabled).toBe(true);
    await user.clear(screen.getByRole('textbox', { name: 'Project folder on that computer' }));
    await user.type(screen.getByRole('textbox', { name: 'Project folder on that computer' }), '/srv/shop');
    await user.selectOptions(computer, 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0');
    await user.click(create);
    await waitFor(() => expect(views.current.get().machine).toBe('e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0'));
    expect(host.log.filter((l) => l.op === 'workspace.create')).toEqual([{ op: 'workspace.create', params: { folder: '/srv/shop' }, via: 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0' }]);
    expect(homeOpen.get()).toBe(false);
  });
});

/** A hosted page whose account has two computers in the workspace `infra`, and a third that waits. */
function twoComputers(): MockTransport {
  const host = new MockTransport({ web: true });
  const infra = { id: 'ws_TGludXhTZXJ2ZXJJbmZyYTE', name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true };
  for (const [id, name] of [
    ['b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0', 'ian-server'],
    ['e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0', 'ian-studio'],
  ] as const) {
    host.addComputer({ machine_id: id, name }, new MockTransport({ computer: { id, name, workspaces: [infra] } }));
  }
  host.addComputer({ machine_id: 'cafe0000cafe0000cafe0000cafe0000', name: 'new-mini', access: 'waiting', lets_you: 'waiting' });
  return host;
}

describe('the home lists workspaces, not computers', () => {
  it('names a workspace once with the computers that are in it, and opens it through the first', async () => {
    const user = userEvent.setup();
    const { renderWindow, views } = await withApp(twoComputers());
    homeOpen.set(true);
    renderWindow(<Home />);
    const list = screen.getByRole('heading', { name: 'Workspaces' }).closest('section') as HTMLElement;
    const tiles = within(list).getAllByRole('button', { name: /^Open / });
    expect(tiles.map((b) => b.getAttribute('aria-label'))).toEqual([`Open ${WORKSPACE.name}`, 'Open infra']);
    const infra = within(list).getByRole('button', { name: 'Open infra' });
    expect(within(infra).getByText('ian-server')).toBeTruthy();
    expect(within(infra).getByText('ian-studio')).toBeTruthy();
    // The computers are folded below: each with what it is in, and why one cannot be opened.
    const computers = screen.getByText('Your computers').closest('details') as HTMLDetailsElement;
    expect(computers.open).toBe(false);
    expect(within(computers).getByText('new-mini').closest('li')?.textContent).toContain('It waits for your approval');
    expect(within(computers).getByText('ian-studio').closest('li')?.textContent).toContain('Workspaces: 1');
    await user.click(infra);
    expect(homeOpen.get()).toBe(false);
    expect(views.current.get().machine).toBe('b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0');
  });

  it('a workspace no computer lets the page into says why and is not opened', async () => {
    const user = userEvent.setup();
    const host = new MockTransport({ empty: true, web: true });
    host.addComputer({ machine_id: 'cafe0000cafe0000cafe0000cafe0000', name: 'new-mini', access: 'waiting', lets_you: 'waiting', workspaces: [{ id: 'ws_later', name: 'later', folder: '/x' }] });
    const { renderWindow, views } = await withApp(host);
    renderWindow(<Home />);
    const tile = screen.getByRole('button', { name: 'Open later' });
    expect(tile.getAttribute('aria-disabled')).toBe('true');
    expect(within(tile).getByText(/It waits for your approval/)).toBeTruthy();
    await user.click(tile);
    expect(views.current.get().machine).toBeNull();
  });

  it('without a workspace it says so, and how a computer comes to be here', async () => {
    const { renderApp } = await withApp(new MockTransport({ empty: true, web: true }));
    renderApp(<Home />);
    expect(screen.getByText(/No workspace yet/)).toBeTruthy();
    // The steps are in "Create a workspace" above, open; the computers stay folded.
    expect(screen.getByRole('button', { name: /^Create a workspace/ }).getAttribute('aria-expanded')).toBe('true');
    expect((screen.getByText('Your computers').closest('details') as HTMLDetailsElement).open).toBe(false);
  });
});

describe('deleting a workspace from the home', () => {
  const SERVER = 'b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0';
  const STUDIO = 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0';
  const INFRA = 'ws_TGludXhTZXJ2ZXJJbmZyYTE';
  type Shape = { owner?: boolean; gone?: 'ended' | 'removed' };

  /** `infra` on two computers of the account; the second one of them holds the key unless a test says otherwise. */
  function account(server: Shape, studio: Shape): { host: MockTransport; server: MockTransport; studio: MockTransport } {
    const host = new MockTransport({ empty: true, web: true });
    const world = (id: string, name: string, shape: Shape): MockTransport => {
      const w = new MockTransport({ computer: { id, name, workspaces: [{ id: INFRA, name: 'infra', folder: '/srv/infra', owner: false, roster_version: 1, online: true, members: 3, ...shape }] } });
      host.addComputer({ machine_id: id, name }, w);
      return w;
    };
    return { host, server: world(SERVER, 'ian-server', server), studio: world(STUDIO, 'ian-studio', studio) };
  }
  const removals = (host: MockTransport): unknown[] => host.log.filter((l) => ['code.off', 'workspace.remove'].includes(l.op)).map((l) => [l.op, l.via, (l.params as { force?: boolean }).force ?? false]);
  const ask = async (user: ReturnType<typeof userEvent.setup>): Promise<HTMLElement> => {
    await user.click(screen.getByRole('button', { name: 'Delete or leave infra' }));
    const dialog = screen.getByRole('dialog');
    await waitFor(() => expect(within(dialog).queryByRole('status')).toBeNull());
    return dialog;
  };

  it('ends it on the computer with the key first, though the home opens it through another, and clears the others', async () => {
    const user = userEvent.setup();
    const { host, studio } = account({}, { owner: true });
    const { renderWindow } = await withApp(host);
    await studio.request('session.start', { workspace: INFRA, kind: 'shell', name: 'build' } as never);
    renderWindow(<Home />);
    const dialog = await ask(user);
    expect(within(dialog).getByRole('heading', { name: 'Delete infra?' })).toBeTruthy();
    expect(dialog.textContent).toContain('It ends for all 3 members');
    expect(dialog.textContent).toContain('ian-studio/build');
    expect(removals(host)).toEqual([]);
    await user.click(within(dialog).getByRole('button', { name: 'Delete workspace' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull());
    expect(screen.queryByRole('dialog')).toBeNull();
    // The mock's daemons are of the time before codes (api 6): no `code.off`.
    expect(removals(host)).toEqual([
      ['workspace.remove', STUDIO, true],
      ['workspace.remove', SERVER, false],
    ]);
    // The links the question opened are closed again.
    expect(host.log.filter((l) => l.op === 'computer.leave').length).toBeGreaterThanOrEqual(2);
  });

  it('Cancel changes nothing', async () => {
    const user = userEvent.setup();
    const { host } = account({ owner: true }, {});
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    await user.click(within(await ask(user)).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(removals(host)).toEqual([]);
    expect(screen.getByRole('button', { name: 'Open infra' })).toBeTruthy();
  });

  it('a session that starts after the question is not ended unseen: the question is asked again and names it', async () => {
    const user = userEvent.setup();
    const { host, server } = account({ owner: true }, {});
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    const dialog = await ask(user);
    await server.request('session.start', { workspace: INFRA, kind: 'shell', name: 'late' } as never);
    await user.click(within(dialog).getByRole('button', { name: 'Delete workspace' }));
    await within(dialog).findByText('ian-server/late');
    expect(screen.getByRole('button', { name: 'Open infra' })).toBeTruthy();
    await user.click(within(dialog).getByRole('button', { name: 'Delete workspace' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull());
  });

  it('another person’s workspace is left, not deleted', async () => {
    const user = userEvent.setup();
    const { host, server, studio } = account({}, {});
    for (const w of [server, studio]) w.roster = [...w.roster.map((m) => ({ ...m, role: 'member' as const })), { user_id: 'google:mei', name: 'Mei', email: 'mei@example.com', role: 'owner', you: false, machines: [], grant_is_default: true }];
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    const dialog = await ask(user);
    expect(within(dialog).getByRole('heading', { name: 'Leave infra?' })).toBeTruthy();
    expect(dialog.textContent).toContain('Only its owner, Mei, can delete it');
    expect(within(dialog).queryByRole('button', { name: 'Delete workspace' })).toBeNull();
    await user.click(within(dialog).getByRole('button', { name: 'Leave workspace' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull());
  });

  it('says so when the computer with the key does not answer, and names it', async () => {
    const user = userEvent.setup();
    const { host, server } = account({}, { owner: true });
    host.setComputer(STUDIO, { online: false });
    const me = server.roster[0]!;
    server.roster = [{ ...me, role: 'owner', machines: [...me.machines, { machine_id: STUDIO, name: 'ian-studio', online: false, this_machine: false }] }];
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    const dialog = await ask(user);
    expect(within(dialog).getByRole('heading', { name: 'infra cannot be deleted now' })).toBeTruthy();
    expect(dialog.textContent).toContain('Not answering now: ian-studio');
    expect(within(dialog).queryByRole('button', { name: 'Delete workspace' })).toBeNull();
    expect(within(dialog).getByRole('button', { name: 'Remove from the list' })).toBeTruthy();
  });

  it('an old smurg left behind on a computer is told apart from the new one: the dialog says how to end it, and then the list forgets it', async () => {
    const user = userEvent.setup();
    const log = '/Users/ian/.smurg/node/run/daemon.log';
    const host = new MockTransport({ empty: true, web: true });
    const old = new MockTransport({ api2: true, computer: { id: STUDIO, name: 'ian-studio', version: '0.8.6', pid: 58883, log, workspaces: [{ id: INFRA, name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true, members: 1 }] } });
    host.addComputer({ machine_id: SERVER, name: 'ian-studio', version: '0.11.0', api: 7 }, new MockTransport({ computer: { id: SERVER, name: 'ian-studio', version: '0.11.0', pid: 45257, log } }));
    host.addComputer({ machine_id: STUDIO, name: 'ian-studio' }, old);
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    // The list says which version runs where.
    expect(screen.getByText('smurg 0.8.6')).toBeTruthy();
    expect(screen.getByText('smurg 0.11.0')).toBeTruthy();
    const dialog = await ask(user);
    expect(dialog.textContent).toContain('the one you use now (0.11.0), and an old one (0.8.6)');
    expect(within(dialog).getByText("ps -p 58883 -o args= | grep -q 'smurg.* daemon' && kill -9 58883")).toBeTruthy();
    expect(within(dialog).queryByRole('button', { name: 'Delete workspace' })).toBeNull();
    // It was ended there.
    host.setComputer(STUDIO, { online: false, workspaces: [{ id: INFRA, name: 'infra', folder: '/srv/infra' }] });
    await user.click(within(dialog).getByRole('button', { name: 'Check again' }));
    await user.click(await within(dialog).findByRole('button', { name: 'Remove from the list' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull());
    expect(host.log.filter((l) => l.op === 'computer.forget').map((l) => l.params)).toEqual([{ machine: STUDIO }]);
    expect(screen.queryByText('smurg 0.8.6')).toBeNull();
    expect(removals(host)).toEqual([]);
  });

  it('a computer whose smurg is only too old is asked to update, with its version', async () => {
    const user = userEvent.setup();
    const host = new MockTransport({ empty: true, web: true });
    host.addComputer({ machine_id: STUDIO, name: 'ian-studio' }, new MockTransport({ api2: true, computer: { id: STUDIO, name: 'ian-studio', version: '0.8.6', log: '/x/daemon.log', workspaces: [{ id: INFRA, name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true, members: 1 }] } }));
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    const dialog = await ask(user);
    expect(dialog.textContent).toContain('Update it first (0.9.5 or later): ian-studio (0.8.6)');
    expect(dialog.textContent).not.toContain('kill');
  });

  it('a computer that is not online can be taken off the list, one that is cannot', async () => {
    const user = userEvent.setup();
    const { host } = account({ owner: true }, {});
    host.setComputer(STUDIO, { online: false });
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    await user.click(screen.getByText('Your computers'));
    expect(screen.queryByRole('button', { name: 'Remove ian-server from the list' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Remove ian-studio from the list' }));
    await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(screen.queryByText('ian-studio')).toBeNull());
    expect(host.log.filter((l) => l.op === 'computer.forget')).toHaveLength(1);
  });

  it('one that ended is only taken off the list', async () => {
    const user = userEvent.setup();
    const { host } = account({ gone: 'ended' }, { gone: 'ended' });
    const { renderWindow } = await withApp(host);
    renderWindow(<Home />);
    const dialog = await ask(user);
    await user.click(within(dialog).getByRole('button', { name: 'Remove from the list' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull());
    expect(removals(host)).toHaveLength(2);
  });

  it('the workspace’s settings delete it too, and go home', async () => {
    const user = userEvent.setup();
    const { host } = account({ owner: true }, {});
    const { renderWindow, views } = await withApp(host);
    homeOpen.set(true);
    renderWindow(<App />);
    await user.click(await screen.findByRole('button', { name: 'Open infra' }));
    await user.click(await screen.findByRole('button', { name: 'Workspace settings' }));
    await user.click(screen.getByRole('button', { name: 'This workspace' }));
    await user.click(await screen.findByRole('button', { name: 'Delete this workspace' }));
    await user.click(await within(screen.getByRole('dialog')).findByRole('button', { name: 'Delete workspace' }));
    await waitFor(() => expect(homeOpen.get()).toBe(true));
    expect(screen.queryByRole('button', { name: 'Open infra' })).toBeNull();
    expect(views.current.get().model.status.get()?.workspaces).toEqual([]);
  });
});

describe('around a workspace on the hosted page', () => {
  it('the way back is at the top left; the top bar has no Home or Terminals, and Code is a toggle', async () => {
    const user = userEvent.setup();
    const { renderWindow, services } = await withApp(new MockTransport({ web: true }));
    renderWindow(<App />);
    const side = await screen.findByRole('navigation', { name: 'Workspace' });
    const bar = document.querySelector('.topbar') as HTMLElement;
    expect(within(bar).queryByRole('button', { name: 'Home' })).toBeNull();
    expect(within(bar).queryByRole('button', { name: 'Terminals' })).toBeNull();
    expect(side.querySelector('button')?.textContent).toBe('Home');
    expect(side.querySelector('.sidebar-head .ws-name')?.textContent).toBe(WORKSPACE.name);

    const code = within(bar).getByRole('button', { name: 'Code' });
    expect(code.getAttribute('aria-pressed')).toBe('false');
    await user.click(code);
    expect(services.ui.get().view).toBe('code');
    expect(code.getAttribute('aria-pressed')).toBe('true');
    await user.click(code);
    expect(services.ui.get().view).toBe('terminals');

    await user.click(within(side).getByRole('button', { name: 'Home' }));
    expect(homeOpen.get()).toBe(true);
    expect(screen.getByRole('heading', { name: 'Welcome, Ian' })).toBeTruthy();
    // On the home page nothing of a workspace is in the bar.
    expect(within(bar).queryByRole('button', { name: 'Code' })).toBeNull();
    // Settings from the home page close back to the home page; the mark leads there too.
    const settings = within(bar).getByRole('button', { name: 'Settings' });
    await user.click(settings);
    expect(screen.queryByRole('heading', { name: 'Welcome, Ian' })).toBeNull();
    await user.click(settings);
    expect(screen.getByRole('heading', { name: 'Welcome, Ian' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: `Open ${WORKSPACE.name}` }));
    expect(homeOpen.get()).toBe(false);
    await user.click(within(bar).getByRole('button', { name: 'smurg, home' }));
    expect(homeOpen.get()).toBe(true);
  });

  it('a workspace two computers of the account are in: the top bar says which one the page works through, and changes it', async () => {
    const user = userEvent.setup();
    const { renderWindow, views } = await withApp(twoComputers());
    homeOpen.set(true);
    renderWindow(<App />);
    await user.click(await screen.findByRole('button', { name: 'Open infra' }));
    const through = (await screen.findByRole('combobox', { name: 'The computer this page works through' })) as HTMLSelectElement;
    expect([...through.options].map((o) => o.textContent)).toEqual(['On ian-server', 'On ian-studio']);
    expect(through.value).toBe('b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0');
    await user.selectOptions(through, 'e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0');
    await waitFor(() => expect(views.current.get().machine).toBe('e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0'));
    expect(homeOpen.get()).toBe(false);
  });
});

describe('the account’s menu', () => {
  it('shows who is logged in, leads to Settings and logs out', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp(new MockTransport({ web: true }));
    renderApp(<AccountMenu />);
    const button = screen.getByRole('button', { name: 'Account: Ian' });
    expect(screen.queryByRole('menu')).toBeNull();
    await user.click(button);
    const menu = screen.getByRole('menu');
    expect(within(menu).getByText('ian@example.com')).toBeTruthy();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('menu')).toBeNull();
    await user.click(button);
    await user.click(screen.getByRole('menuitem', { name: 'Settings' }));
    expect(services.ui.get().view).toBe('settings');
    expect(screen.queryByRole('menu')).toBeNull();
    await user.click(button);
    await user.click(screen.getByRole('menuitem', { name: 'Home' }));
    expect(homeOpen.get()).toBe(true);
    await user.click(button);
    await user.click(screen.getByRole('menuitem', { name: 'Log out' }));
    await waitFor(() => expect(mock.log.some((line) => line.op === 'login.logout')).toBe(true));
  });

  it('is not there without an account, and draws one or two letters for a person', async () => {
    const { renderApp } = await withApp(new MockTransport({ empty: true }));
    const { container } = renderApp(<AccountMenu />);
    expect(container.querySelector('.account')).toBeNull();
    expect(initials('Ian')).toBe('I');
    expect(initials('ann lee')).toBe('AL');
    expect(initials('  林 冠 ')).toBe('林冠');
    expect(initials('')).toBe('?');
  });
});
