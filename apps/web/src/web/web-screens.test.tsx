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
import { homeOpen, pendingJoin } from './home-state.ts';
import { Login } from './Login.tsx';

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  pendingJoin.set(null);
  homeOpen.set(false);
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
    expect(assign).toHaveBeenCalledWith(`https://relay.example/auth/web?return_to=${encodeURIComponent('https://web.example/?relay=x')}`);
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
    await user.click(screen.getByRole('button', { name: 'Copy: smurg login' }));
    expect(writeText).toHaveBeenCalledWith('smurg login');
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
    const tiles = within(list).getAllByRole('button');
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
    expect((screen.getByText('Your computers').closest('details') as HTMLDetailsElement).open).toBe(true);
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
