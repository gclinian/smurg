// The computers of one account in the window: the picker, where am I, the lost link, the waiting computer, the
// welcome page's card, Settings, Your computers, and going back to the computer shown when the app was closed.
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import type { WorkspaceInfo } from '../api/generated/index.ts';
import { WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { ViaTransport } from '../api/via-transport.ts';
import { ComputersSection } from '../screens/settings/ComputersSection.tsx';
import { settingsTab } from '../screens/settings/Settings.tsx';
import { toggleView } from '../state/ui.ts';
import { ComputerViews } from '../state/computers.ts';
import { loaded, withApp } from '../testing/render.tsx';
import { App } from './App.tsx';
import { laterComputers } from './Computers.tsx';

const SERVER = 'b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0';
const MINI = 'cafe0000cafe0000cafe0000cafe0000';
const DESKTOP = 'd0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0';
const INFRA: WorkspaceInfo = { id: 'ws_TGludXhTZXJ2ZXJJbmZyYTE', name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true };
const fast = { via: (host: ConstructorParameters<typeof ViaTransport>[0], machine: string) => new ViaTransport(host, machine, { backoffMs: [20, 40], refusedMs: 80 }) };

afterEach(() => {
  laterComputers.set(new Set());
  settingsTab.set('account');
});

/** This computer with the demo workspace (or none), ian-server with `infra` (or none), ian-desktop offline, new-mini waiting. */
function account(options: { localWorkspaces?: boolean; serverWorkspaces?: boolean; waiting?: boolean } = {}): MockTransport {
  const host = new MockTransport();
  if (options.localWorkspaces === false) host.workspaces = [];
  const world = new MockTransport({ computer: { id: SERVER, name: 'ian-server', workspaces: options.serverWorkspaces === false ? [] : [INFRA] } });
  host.addComputer({ machine_id: SERVER, name: 'ian-server' }, world);
  host.addComputer({ machine_id: DESKTOP, name: 'ian-desktop', online: false, lets_you: undefined, last_seen: Date.now() - 3_600_000 });
  if (options.waiting !== false) host.addComputer({ machine_id: MINI, name: 'new-mini', access: 'waiting', lets_you: 'waiting' });
  return host;
}

async function answer(user: ReturnType<typeof userEvent.setup>, title: RegExp, button: string): Promise<void> {
  const ask = await screen.findByRole('dialog', { name: title });
  await user.click(within(ask).getByRole('button', { name: button }));
}

describe('the picker', () => {
  it('lists this computer and each other computer with its workspaces; one that cannot be opened says why', async () => {
    const { renderWindow } = await withApp(account(), fast);
    renderWindow(<App />);
    const picker = screen.getByRole('combobox', { name: 'Computer and workspace' }) as HTMLSelectElement;
    const groups = [...picker.querySelectorAll('optgroup')].map((g) => [g.label, [...g.querySelectorAll('option')].map((o) => `${o.textContent}${o.disabled ? ' (off)' : ''}`)]);
    expect(groups).toEqual([
      ['This computer (ian-laptop)', ['checkout-app']],
      ['ian-server', ['infra']],
      ['ian-desktop (offline)', ['Cannot be opened from here now (off)']],
      ['new-mini (waits for your approval there)', ['Cannot be opened from here now (off)']],
    ]);
    expect(picker.value).toBe(`local|${WORKSPACE.id}`);
  });

  it('opens a workspace of another computer: the window says where it is, and goes back in one click', async () => {
    const user = userEvent.setup();
    const { renderWindow, views, mock } = await withApp(account(), fast);
    renderWindow(<App />);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Computer and workspace' }), `${SERVER}|${INFRA.id}`);
    expect(views.current.get().machine).toBe(SERVER);
    expect(screen.getByText('On ian-server')).toBeTruthy();
    await loaded(views.current.get().model);
    expect(views.current.get().model.workspaceId.get()).toBe(INFRA.id);
    expect((screen.getByRole('combobox', { name: 'Computer and workspace' }) as HTMLSelectElement).value).toBe(`${SERVER}|${INFRA.id}`);
    // The sidebar's foot names the computer shown.
    expect(screen.getByText('another of your computers')).toBeTruthy();
    // Its own tree does not call it "this computer".
    expect(screen.queryByText('this computer')).toBeNull();
    expect(within(screen.getByRole('navigation', { name: 'Workspace' })).getAllByText('ian-server').length).toBeGreaterThan(0);
    // Its requests went with via; this computer's model saw none of its events.
    expect(mock.log.some((l) => l.op === 'session.list' && l.via === SERVER)).toBe(true);
    await user.click(screen.getByRole('button', { name: 'Back to this computer' }));
    expect(views.current.get().machine).toBeNull();
    expect(screen.queryByText('On ian-server')).toBeNull();
    await waitFor(() => expect(mock.log.some((l) => l.op === 'computer.leave' && (l.params as { machine: string }).machine === SERVER)).toBe(true));
  });

  it('works when this computer has no workspace and the other computer has none either', async () => {
    const user = userEvent.setup();
    const { renderWindow, views } = await withApp(account({ localWorkspaces: false, serverWorkspaces: false, waiting: false }), fast);
    renderWindow(<App />);
    // The welcome page lists ian-server, without a workspace, with Open.
    expect(screen.getByRole('heading', { name: 'Your other computers' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Open ian-server' }));
    expect(views.current.get().machine).toBe(SERVER);
    await screen.findByRole('heading', { name: 'ian-server has no workspace yet' });
    expect(screen.getByText('For a project folder on ian-server. You can invite people afterwards.')).toBeTruthy();
    expect(screen.getByText('The full path of a folder on ian-server.')).toBeTruthy();
    expect(screen.getByText('The folder is on ian-server, the computer this window shows.')).toBeTruthy();
    // No card of "your other computers" about the computer shown.
    expect(screen.queryByRole('heading', { name: 'Your other computers' })).toBeNull();
  });
});

describe('names', () => {
  it('a computer named like another (the same host name) is told apart by its fingerprint', async () => {
    const { shownName } = await import('./Computers.tsx');
    const view = (machine_id: string, name: string) => ({ machine_id, name, online: true, access: 'allowed' as const, fingerprint: machine_id.slice(0, 4), first_seen: 0, last_seen: 0 });
    const a = view('aaaa0000000000000000000000000000', 'box');
    const b = view('bbbb0000000000000000000000000000', 'box');
    const c = view('cccc0000000000000000000000000000', 'server');
    expect([a, b, c].map((x) => shownName(x, [a, b, c], 'laptop'))).toEqual(['box · aaaa', 'box · bbbb', 'server']);
    expect(shownName(c, [c], 'server')).toBe('server · cccc');
  });
});

describe('the welcome page', () => {
  it('lists the other computers’ workspaces with Open, and opens one there', async () => {
    const user = userEvent.setup();
    const { renderWindow, views } = await withApp(account({ localWorkspaces: false }), fast);
    renderWindow(<App />);
    const card = screen.getByRole('heading', { name: 'Your other computers' }).closest('.onboard-card') as HTMLElement;
    expect(within(card).getByText('/srv/infra')).toBeTruthy();
    expect(within(card).getByText('It is not online now.')).toBeTruthy();
    expect(within(card).getByText(/It waits for your approval/)).toBeTruthy();
    await user.click(within(card).getByRole('button', { name: 'Open infra on ian-server' }));
    expect(views.current.get().machine).toBe(SERVER);
    await loaded(views.current.get().model);
    expect(views.current.get().model.workspaceId.get()).toBe(INFRA.id);
    expect(screen.getByText('On ian-server')).toBeTruthy();
  });

  it('says how other computers appear when none was met yet', async () => {
    const host = new MockTransport();
    host.workspaces = [];
    const { renderWindow } = await withApp(host);
    renderWindow(<App />);
    expect(screen.getByText('None yet. Log in to smurg with the same account on your other computer, and it appears here.')).toBeTruthy();
  });
});

describe('the lost link', () => {
  it('says why, that it tries again, and offers the way back; then the view comes back by itself', async () => {
    const user = userEvent.setup();
    const { renderWindow, views, mock } = await withApp(account(), fast);
    renderWindow(<App />);
    act(() => views.open(SERVER, INFRA.id));
    await loaded(views.current.get().model);
    act(() => mock.endLink(SERVER, 'ian-server blocked this computer'));
    const banner = await screen.findByRole('alert');
    expect(banner.textContent).toContain('The connection to ian-server was lost. Trying again in 1 s.');
    expect(banner.textContent).toContain('ian-server blocked this computer');
    expect(within(banner).getByRole('button', { name: 'Back to this computer' })).toBeTruthy();
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
    // Blocked for real now: the banner stays and says what ian-server says.
    mock.setComputer(SERVER, { lets_you: 'blocked' });
    act(() => mock.endLink(SERVER, 'ian-server blocked ian-laptop'));
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('ian-server blocked ian-laptop. On ian-server: smurg computers allow ian-laptop'));
    await user.click(within(screen.getByRole('alert')).getByRole('button', { name: 'Back to this computer' }));
    expect(views.current.get().machine).toBeNull();
  });
});

describe('a computer that waits for approval here', () => {
  it('is named with its fingerprint; Allow allows it, Later hides it until the app starts again', async () => {
    const user = userEvent.setup();
    const { renderWindow, mock } = await withApp(account(), fast);
    renderWindow(<App />);
    const banner = screen.getByText('new-mini is a computer of your account and wants to use this one. Its fingerprint is cafe-0000-cafe-0000.').closest('.banner') as HTMLElement;
    await user.click(within(banner).getByRole('button', { name: 'Later' }));
    expect(screen.queryByText(/new-mini is a computer of your account/)).toBeNull();
    act(() => laterComputers.set(new Set()));
    await user.click(within(screen.getByText(/new-mini is a computer/).closest('.banner') as HTMLElement).getByRole('button', { name: 'Allow' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'computer.allow' && (l.params as { machine: string }).machine === MINI)).toBe(true));
    await waitFor(() => expect(screen.queryByText(/new-mini is a computer/)).toBeNull());
  });

  it('Block asks first', async () => {
    const user = userEvent.setup();
    const { renderWindow, mock } = await withApp(account(), fast);
    renderWindow(<App />);
    await user.click(within(screen.getByText(/new-mini is a computer/).closest('.banner') as HTMLElement).getByRole('button', { name: 'Block' }));
    await answer(user, /^Block new-mini\?/, 'Block');
    await waitFor(() => expect(mock.log.some((l) => l.op === 'computer.block')).toBe(true));
  });
});

describe('Settings, Your computers', () => {
  it('shows this computer’s fingerprint, the three choices, and each computer with Allow and Block', async () => {
    const user = userEvent.setup();
    const { renderApp, mock } = await withApp(account());
    renderApp(<ComputersSection />);
    expect(screen.getByText('a1b2-c3d4-e5f6-0718')).toBeTruthy();
    expect(screen.getByText(/anyone who can log in to smurg as you can use this computer through smurg/)).toBeTruthy();
    expect(screen.getByText(/waits until you allow it here, once/)).toBeTruthy();
    await user.click(screen.getByRole('radio', { name: /Ask me first/ }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'settings.set' && (l.params as { own_computers?: string }).own_computers === 'ask')).toBe(true));
    await waitFor(() => expect((screen.getByRole('radio', { name: /Ask me first/ }) as HTMLInputElement).checked).toBe(true));
    const server = screen.getByRole('listitem', { name: 'ian-server' });
    expect(within(server).getByText('May use this computer')).toBeTruthy();
    expect(within(server).getByText('Lets this computer in')).toBeTruthy();
    expect(within(server).getByText('infra')).toBeTruthy();
    const desktop = screen.getByRole('listitem', { name: 'ian-desktop' });
    expect(within(desktop).getByText('Not known while it is offline')).toBeTruthy();
    expect(within(desktop).getByText(/Offline, last seen/)).toBeTruthy();
    await user.click(within(server).getByRole('button', { name: 'Block ian-server' }));
    await answer(user, /^Block ian-server\?/, 'Block');
    await waitFor(() => expect(within(screen.getByRole('listitem', { name: 'ian-server' })).getByText('Blocked here')).toBeTruthy());
    await user.click(within(screen.getByRole('listitem', { name: 'ian-server' })).getByRole('button', { name: 'Allow ian-server' }));
    await waitFor(() => expect(within(screen.getByRole('listitem', { name: 'ian-server' })).getByText('May use this computer')).toBeTruthy());
  });

  it('is about this computer while another one is shown', async () => {
    const { renderWindow, views } = await withApp(account(), fast);
    settingsTab.set('computers');
    renderWindow(<App />);
    act(() => views.open(SERVER, INFRA.id));
    await loaded(views.current.get().model);
    await userEvent.setup().click(screen.getByRole('button', { name: /^Settings/ }));
    expect(screen.getByText('a1b2-c3d4-e5f6-0718')).toBeTruthy();
    expect(screen.getByText('What your other computers may do on ian-laptop')).toBeTruthy();
  });

  it('says the daemon is older when it has no computers of one account', async () => {
    const { renderApp } = await withApp(new MockTransport({ api1: true }));
    renderApp(<ComputersSection />);
    expect(screen.getByText(/The smurg daemon on this computer is an older version/)).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
  });
});

describe('the computer shown when the app was closed', () => {
  const remember = (machine: string): void => window.localStorage.setItem('smurg.computer', machine);

  it('is shown again once this computer lists it as online and letting this one in', async () => {
    remember(SERVER);
    const { views } = await withApp(account(), fast);
    views.restore();
    expect(views.current.get().machine).toBe(SERVER);
    views.dispose();
  });

  it('is not when it is offline, refuses this one, or the daemon is older', async () => {
    for (const host of [account(), new MockTransport({ api1: true })]) {
      remember(MINI);
      const { views } = await withApp(host, fast);
      views.restore();
      expect(views.current.get().machine).toBeNull();
      expect(window.localStorage.getItem('smurg.computer')).toBeNull();
    }
  });

  it('waits for this computer’s first status before deciding', async () => {
    remember(SERVER);
    const host = account();
    const { AppModel } = await import('../state/model.ts');
    const local = new AppModel(host, { local: true });
    const views = new ComputerViews(local, host, fast);
    views.restore();
    expect(views.current.get().machine).toBeNull();
    local.start();
    await loaded(local);
    expect(views.current.get().machine).toBe(SERVER);
    views.dispose();
  });

  it('keeps the settings that were opened while it waited', async () => {
    remember(SERVER);
    const { views } = await withApp(account(), fast);
    views.current.get().ui.set((v) => toggleView(v, 'settings'));
    views.restore();
    expect(views.current.get().machine).toBe(SERVER);
    expect(views.current.get().ui.get()).toMatchObject({ view: 'settings', under: 'terminals' });
    views.dispose();
  });
});
