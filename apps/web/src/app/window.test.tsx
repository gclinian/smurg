// The window as the first test in a real one found it (0.8.2): what works without a workspace, what the connection
// pill says, and that state on screen follows the daemon.
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DAMAGED_WORKSPACE, M, WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { withApp } from '../testing/render.tsx';
import { examplePath } from '../ui/format.ts';
import { App } from './App.tsx';
import { keyboardHome, mayTakeKeyboard } from '../terminal/keyboard.ts';
import { ConfirmHost, confirmAction } from '../ui/confirm.tsx';
import { SELECTABLE_CONTENT, allowsNativeMenu } from './context-menu.ts';

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('without a workspace', () => {
  it('Settings has the account, joining and the language; the other buttons say why they do nothing', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp(new MockTransport({ empty: true }));
    renderApp(<App />);
    expect(screen.getByRole('heading', { name: 'Welcome to smurg' })).toBeTruthy();
    for (const name of ['Code', 'Inbox', 'Mail', 'Tasks']) {
      const button = screen.getByRole('button', { name });
      expect([name, button.getAttribute('aria-disabled')]).toEqual([name, 'true']);
      expect(button.title).toBe(`${name}: create or join a workspace first`);
      await user.click(button);
    }
    expect(services.ui.get().view).toBe('terminals');
    expect(services.ui.get().drawer).toBeNull();

    await user.click(screen.getByRole('button', { name: 'Settings' }));
    const nav = screen.getByRole('navigation', { name: 'Settings' });
    expect(within(nav).getAllByRole('button').map((b) => b.textContent)).toEqual(['Back', 'Account', 'Your computers', 'Language and look', 'Join a workspace']);
    expect(screen.getByRole('heading', { name: 'Account' })).toBeTruthy();
    await user.click(within(nav).getByRole('button', { name: 'Language and look' }));
    expect(screen.getByLabelText('Language')).toBeTruthy();
    // The second press of Settings goes back to the welcome page.
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    expect(screen.getByRole('heading', { name: 'Welcome to smurg' })).toBeTruthy();
  });

  it('the example folder is in this computer’s form, a hint and not a value', async () => {
    const { renderApp } = await withApp(new MockTransport({ empty: true }));
    renderApp(<App />);
    const folder = screen.getByLabelText('Project folder') as HTMLInputElement;
    expect(folder.value).toBe('');
    expect(folder.placeholder).toBe('');
    expect(screen.getAllByText(`The full path, for example ${examplePath()}.`).length).toBeGreaterThan(0);
    expect(examplePath({ userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15', platform: 'MacIntel' })).toBe('/Users/you/src/project');
    expect(examplePath({ userAgent: 'Mozilla/5.0 (X11; Linux x86_64)', platform: 'Linux x86_64' })).toBe('/home/you/src/project');
    expect(examplePath({ userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)', platform: 'Win32' })).toBe('C:\\Users\\you\\src\\project');
  });
});

describe('the connection pill', () => {
  it('says that it is smurg on this computer, before any login, and explains the difference to the workspace', async () => {
    const { renderApp } = await withApp(new MockTransport({ empty: true }));
    renderApp(<App />);
    const pill = screen.getAllByRole('status').find((s) => s.classList.contains('conn')) as HTMLElement;
    expect(pill.textContent).toContain('smurg on this computer');
    expect(pill.textContent).not.toMatch(/^Connected/);
    expect(pill.title).toMatch(/whether this computer reaches the workspace is shown next to the workspace’s name/);
  });
});

describe('state on screen follows the daemon', () => {
  it('asks for status again while the workspace shows Offline, until it is online', async () => {
    const mock = new MockTransport();
    mock.workspaces = [{ ...WORKSPACE, online: false }];
    const { renderApp } = await withApp(mock);
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    renderApp(<App />);
    const relay = (): string => document.querySelector('.ws-relay > span:last-child')?.textContent ?? '';
    expect(relay()).toBe('Offline');
    // The daemon's relay connection opens; no event says so.
    mock.workspaces = [{ ...WORKSPACE, online: true }];
    await act(async () => {
      vi.advanceTimersByTime(3_000);
    });
    await waitFor(() => expect(relay()).toBe('Online'));
  });

  it('leaves the welcome page when a workspace was made outside the window', async () => {
    const mock = new MockTransport({ empty: true });
    const { renderApp } = await withApp(mock);
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    renderApp(<App />);
    expect(screen.getByRole('heading', { name: 'Welcome to smurg' })).toBeTruthy();
    // `smurg workspace create` in a terminal: no event says so.
    mock.workspaces = [{ ...WORKSPACE }];
    await act(async () => {
      vi.advanceTimersByTime(3_000);
    });
    await waitFor(() => expect(screen.queryByRole('heading', { name: 'Welcome to smurg' })).toBeNull());
    expect(document.querySelector('.ws-relay')).toBeTruthy();
  });

  it('asks a newly reachable machine for its sessions again, and says in words why it cannot', async () => {
    const mock = new MockTransport();
    const { renderApp, services } = await withApp(mock);
    renderApp(<App />);
    // Mei's computer is listed online, but its channel is not open yet.
    const mei = mock.roster.find((m) => m.name === 'Mei')!.machines[0]!;
    mei.online = false;
    await act(() => services.model.refreshSessions(M.mei));
    mei.online = true;
    expect(services.model.sessionErrors.get()[M.mei]).toBe('unavailable');
    services.model.sessions.set((all) => ({ ...all, [M.mei]: [] }));
    await waitFor(() => expect(screen.getByText('Cannot reach this computer right now.')).toBeTruthy());
    expect(screen.queryByText(/unavailable/)).toBeNull();
    // About a second later it is asked again, and lists.
    await waitFor(() => expect(services.model.sessionErrors.get()[M.mei]).toBeUndefined(), { timeout: 3_000 });
    expect(services.model.sessions.get()[M.mei]?.length).toBeGreaterThan(0);
    services.model.dispose();
  });

  it('a sessions event clears an old error for that machine', async () => {
    const { services } = await withApp();
    services.model.sessionErrors.set({ [M.mei]: 'unavailable' });
    services.model.handle({ event: 'sessions', data: { workspace: WORKSPACE.id, machine: M.mei, sessions: [] } });
    expect(services.model.sessionErrors.get()[M.mei]).toBeUndefined();
  });
});

describe('the right-click menu', () => {
  const at = (html: string, selector: string): Element => {
    document.body.innerHTML = html;
    return document.querySelector(selector) as Element;
  };

  it('is the app’s (none) on names and buttons, the webview’s in fields, the editor and a terminal with a selection', () => {
    expect(allowsNativeMenu(at('<span class="tree-machine-name">bo-box</span>', 'span'), null)).toBe(false);
    expect(allowsNativeMenu(at('<button>x</button>', 'button'), null)).toBe(false);
    expect(allowsNativeMenu(at('<input type="text">', 'input'), null)).toBe(true);
    expect(allowsNativeMenu(at('<textarea></textarea>', 'textarea'), null)).toBe(true);
    expect(allowsNativeMenu(at('<input type="radio">', 'input'), null)).toBe(false);
    expect(allowsNativeMenu(at('<div class="monaco-editor"><div class="view-line">x</div></div>', '.view-line'), null)).toBe(true);
    expect(allowsNativeMenu(at('<div class="xterm" data-has-selection="false"><div class="xterm-screen"></div></div>', '.xterm-screen'), null)).toBe(false);
    expect(allowsNativeMenu(at('<div class="xterm" data-has-selection="true"><div class="xterm-screen"></div></div>', '.xterm-screen'), null)).toBe(true);
    const body = at('<pre class="message-body">some mail text</pre>', 'pre');
    const range = document.createRange();
    range.selectNodeContents(body);
    const selection = document.getSelection() as Selection;
    selection.removeAllRanges();
    selection.addRange(range);
    expect(allowsNativeMenu(body, selection)).toBe(true);
    // WebKit selects the word under a right click first: on the interface's own text that is no reason for the menu.
    const name = at('<span class="tree-machine-name">bo-box</span>', 'span');
    const word = document.createRange();
    word.selectNodeContents(name);
    selection.removeAllRanges();
    selection.addRange(word);
    expect(allowsNativeMenu(name, selection)).toBe(false);
    // Text selected in a mail, a right click elsewhere: no menu there.
    document.body.innerHTML = '<pre class="message-body">mail</pre><button>x</button>';
    const range2 = document.createRange();
    range2.selectNodeContents(document.querySelector('pre') as Node);
    selection.removeAllRanges();
    selection.addRange(range2);
    expect(allowsNativeMenu(document.querySelector('button'), selection)).toBe(false);
    selection.removeAllRanges();
    document.body.innerHTML = '';
  });

  it('only the content areas can be selected: the stylesheet lists exactly SELECTABLE_CONTENT', () => {
    const css = readFileSync(join(import.meta.dirname, '..', 'styles', 'base.css'), 'utf8');
    expect(css).toMatch(/body \{\s*-webkit-user-select: none;\s*user-select: none;/);
    const block = /\/\* selectable-content: start \*\/([\s\S]*?)\/\* selectable-content: end \*\//.exec(css)?.[1] ?? '';
    const listed = block
      .split(',')
      .map((x) => x.trim())
      .filter(Boolean);
    expect(listed).toEqual([...SELECTABLE_CONTENT]);
  });
});

describe('the terminals stay while another view is shown', () => {
  it('Code and Settings hide the panes instead of closing them (no new attach, no new snapshot)', async () => {
    const user = userEvent.setup();
    // xterm.js asks for matchMedia (device pixel ratio), which jsdom lacks.
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
    const { renderApp, services, mock } = await withApp();
    renderApp(<App />);
    act(() => services.ui.set((s) => ({ ...s, panes: [{ machine: M.ianLaptop, session: 's_1a00000000000003' }], focused: 0 })));
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'session.attach')).toHaveLength(1));
    const pane = document.querySelector('section.pane') as HTMLElement;
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    expect(pane.isConnected).toBe(true);
    expect(pane.closest('.terminals')?.hasAttribute('hidden')).toBe(true);
    // The terminals are what a workspace shows by itself: the second press of Settings goes back to them.
    expect(screen.queryByRole('button', { name: 'Terminals' })).toBeNull();
    // Settings are the person's own: no workspace is around them, and no tab of one is in them.
    expect(screen.queryByRole('navigation', { name: 'Workspace' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'People on this computer' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    expect(document.querySelector('section.pane')).toBe(pane);
    expect(pane.closest('.terminals')?.hasAttribute('hidden')).toBe(false);
    // The workspace's own settings are beside its name, with its sidebar still there; the second press closes them.
    const own = screen.getByRole('button', { name: 'Workspace settings' });
    await user.click(own);
    expect(own.getAttribute('aria-pressed')).toBe('true');
    const nav = screen.getByRole('navigation', { name: 'Workspace settings' });
    expect([...nav.querySelectorAll('.settings-tab')].map((b) => b.textContent)).toEqual(['People on this computer', 'Invites', 'This workspace']);
    expect(screen.getByRole('navigation', { name: 'Workspace' })).toBeTruthy();
    expect(pane.isConnected).toBe(true);
    await user.click(own);
    expect(screen.queryByRole('navigation', { name: 'Workspace settings' })).toBeNull();
    expect(pane.closest('.terminals')?.hasAttribute('hidden')).toBe(false);
    expect(mock.log.filter((l) => l.op === 'session.attach')).toHaveLength(1);
    expect(mock.log.filter((l) => l.op === 'session.detach')).toHaveLength(0);
  });
});

describe('a computer with more than one workspace', () => {
  it('names the workspace when it opens a terminal, here and on another computer', async () => {
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
    // The daemon refuses a request that names no workspace as soon as it has two (a damaged one counts).
    const mock = new MockTransport();
    mock.workspaces.push({ ...DAMAGED_WORKSPACE });
    const { renderApp, services } = await withApp(mock);
    renderApp(<App />);
    act(() =>
      services.ui.set((s) => ({
        ...s,
        panes: [
          { machine: M.ianLaptop, session: 's_1a00000000000003' },
          { machine: M.mei, session: 's_2b00000000000001' },
        ],
        focused: 0,
      })),
    );
    await waitFor(() => expect(mock.log.filter((l) => l.op === 'session.attach')).toHaveLength(2));
    const attaches = mock.log.filter((l) => l.op === 'session.attach').map((l) => l.params as { workspace?: string; machine?: string });
    expect(attaches.map((p) => p.workspace)).toEqual([mock.workspaces[0]?.id, mock.workspaces[0]?.id]);
    expect(attaches.map((p) => p.machine)).toEqual([undefined, M.mei]);
    expect(screen.queryByText(/several workspaces/)).toBeNull();
    // What is typed goes the same way.
    expect(services.model.machineParam(M.ianLaptop)).toEqual({ workspace: mock.workspaces[0]?.id });
    expect(services.model.machineParam(M.mei)).toEqual({ workspace: mock.workspaces[0]?.id, machine: M.mei });
    await mock.request('session.input', { ...services.model.machineParam(M.ianLaptop), session: 's_1a00000000000003', data: 'eA==' });
    await expect(mock.request('session.input', { session: 's_1a00000000000003', data: 'eA==' })).rejects.toMatchObject({ code: 'no_workspace' });
  });
});

describe('the keyboard goes back to the terminal when a dialog closes', () => {
  it('counts every close, whatever the answer, and Escape closes', async () => {
    const user = userEvent.setup();
    render(<ConfirmHost />);
    const before = keyboardHome.get();
    let answer: Promise<boolean> = Promise.resolve(true);
    act(() => {
      answer = confirmAction({ title: 'End it?', confirm: 'End', danger: true });
    });
    await user.keyboard('{Escape}');
    await expect(answer).resolves.toBe(false);
    expect(keyboardHome.get()).toBe(before + 1);
    act(() => {
      answer = confirmAction({ title: 'End it?', confirm: 'End', danger: true });
    });
    await user.click(screen.getByRole('button', { name: 'End' }));
    await expect(answer).resolves.toBe(true);
    expect(keyboardHome.get()).toBe(before + 2);
  });
});

describe('the keyboard goes back to the terminal after a press on the interface and when a drawer closes', () => {
  it('counts a mouse press and a closed drawer, not a press that selected text, and not a key on a button', async () => {
    const user = userEvent.setup();
    const { renderApp, services } = await withApp();
    renderApp(<App />);
    const top = await screen.findByRole('button', { name: 'Mail' });
    // A press on the interface (here: nothing that takes the focus, as a name or an empty part of the sidebar).
    let before = keyboardHome.get();
    await user.click(document.querySelector('.sidebar') as HTMLElement);
    expect(keyboardHome.get()).toBe(before + 1);
    // A press that selects text (to copy a mail, say) keeps the selection, also when it ends outside the text.
    const mail = document.createElement('p');
    mail.className = 'message-body';
    document.body.append(mail);
    const selection = vi.spyOn(window, 'getSelection').mockReturnValue({ isCollapsed: false, toString: () => 'some mail' } as Selection);
    before = keyboardHome.get();
    await user.pointer([{ keys: '[MouseLeft>]', target: mail }, { target: document.querySelector('.sidebar') as HTMLElement }, { keys: '[/MouseLeft]' }]);
    expect(keyboardHome.get()).toBe(before);
    // A later press on the interface: WebKit leaves the old selection there (the interface cannot be selected).
    await user.click(document.querySelector('.sidebar') as HTMLElement);
    expect(keyboardHome.get()).toBe(before + 1);
    selection.mockRestore();
    mail.remove();
    // A key on a button does not take the focus from the person who moves with the keyboard.
    top.focus();
    before = keyboardHome.get();
    await user.keyboard('{Enter}');
    expect(services.ui.get().drawer).toBe('mail');
    expect(keyboardHome.get()).toBe(before);
    // A drawer that closes, by a shortcut too: what had the focus in it is gone.
    act(() => services.ui.set((s) => ({ ...s, drawer: null })));
    expect(keyboardHome.get()).toBe(before + 1);
  });

  it('never from a field in use', () => {
    document.body.innerHTML = '<textarea id="reply"></textarea><button id="b">x</button>';
    (document.getElementById('reply') as HTMLElement).focus();
    expect(mayTakeKeyboard(document)).toBe(false);
    (document.getElementById('reply') as HTMLElement).blur();
    expect(mayTakeKeyboard(document)).toBe(true);
  });
});
