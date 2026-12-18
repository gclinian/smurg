// The hosted page's own screens on the mock: the login and the sign-up, the home, the account's menu.
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { AccountMenu, initials } from '../app/AccountMenu.tsx';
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
