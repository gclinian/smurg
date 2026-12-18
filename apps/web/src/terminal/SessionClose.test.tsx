// Ending, taking off and removing sessions from the sidebar rows and the pane head, on this computer and on others;
// and taking a workspace off this computer.
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DAMAGED_WORKSPACE, M, OWN_SESSION, WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { App, ConnectionBanner } from '../app/App.tsx';
import { WorkspaceSettings, workspaceTab } from '../screens/settings/WorkspaceSettings.tsx';
import { Sidebar } from '../screens/Sidebar.tsx';
import { notices } from '../state/notices.ts';
import { withApp } from '../testing/render.tsx';

async function answer(user: ReturnType<typeof userEvent.setup>, title: RegExp, button: string): Promise<HTMLElement> {
  const ask = await screen.findByRole('dialog', { name: title });
  const text = ask.textContent ?? '';
  await user.click(within(ask).getByRole('button', { name: button }));
  const shown = document.createElement('div');
  shown.textContent = text;
  return shown;
}

const said = (text: RegExp): Promise<void> => waitFor(() => expect(notices.get().map((n) => n.text).some((n) => text.test(n))).toBe(true));

afterEach(() => {
  notices.set([]);
  vi.unstubAllGlobals();
  workspaceTab.set('grants');
});

describe('sessions on the sidebar', () => {
  it('ends a session on another computer with the agent role there, then removes it from the list', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Sidebar />);
    const end = await screen.findByRole('button', { name: 'End the session mei-mbp/checkout: the program in it stops' });
    expect((end as HTMLButtonElement).disabled).toBe(false);
    await user.click(end);
    const ask = await answer(user, /^End the session mei-mbp\/checkout\?/, 'End session');
    expect(ask.textContent).toMatch(/stops on mei-mbp, for everyone who watches it/);
    await waitFor(() => expect(mock.log.find((l) => l.op === 'session.close')?.params).toEqual({ workspace: WORKSPACE.id, machine: M.mei, session: 's_2b00000000000001' }));
    const remove = await screen.findByRole('button', { name: 'Remove the ended session mei-mbp/checkout from the list' });
    await user.click(remove);
    const asked = await answer(user, /^Remove the ended session mei-mbp\/checkout from the list\?/, 'Remove from the list');
    expect(asked.textContent).toMatch(/a day after they ended/);
    await waitFor(() => expect(services.model.sessions.get()[M.mei]?.some((s) => s.id === 's_2b00000000000001')).toBe(false));
  });

  it('says why it cannot: no agent role there, an older smurg there', async () => {
    const mock = new MockTransport();
    const mei = mock.roster.flatMap((m) => m.machines).find((m) => m.machine_id === M.mei)!;
    mei.features = ['task_to_agent', 'agents', 'transcript'];
    const { renderApp } = await withApp(mock);
    renderApp(<Sidebar />);
    const viewer = await screen.findByRole('button', { name: 'End the session ravi-linux/infra: the program in it stops' });
    expect((viewer as HTMLButtonElement).disabled).toBe(true);
    expect(viewer.title).toBe('You need the agent role on ravi-linux for this. Ravi can give it to you in their workspace settings.');
    const ended = screen.getByRole('button', { name: 'Remove the ended session ravi-linux/old-migration from the list' });
    expect((ended as HTMLButtonElement).disabled).toBe(true);
    const older = screen.getByRole('button', { name: 'End the session mei-mbp/checkout: the program in it stops' });
    expect((older as HTMLButtonElement).disabled).toBe(true);
    expect(older.title).toBe('mei-mbp runs an older smurg that cannot do this for another computer: update smurg there.');
  });

  it('takes a registered agent off the list and says it keeps running', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<Sidebar />);
    await user.click(await screen.findByRole('button', { name: 'Take ian-laptop/flaky-test off the list: its agent keeps running' }));
    const ask = await answer(user, /^Take ian-laptop\/flaky-test off the list\?/, 'Take off the list');
    expect(ask.textContent).toMatch(/Claude Code keeps running in its own terminal on this computer/);
    await waitFor(() => expect(services.model.sessions.get()[M.ianLaptop]?.some((s) => s.id === OWN_SESSION)).toBe(false));
    expect(mock.log.find((l) => l.op === 'session.close')?.params).toEqual({ workspace: WORKSPACE.id, session: OWN_SESSION });
  });

  it('names the workspace when the computer has two', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    mock.workspaces.push({ ...DAMAGED_WORKSPACE });
    const { renderApp } = await withApp(mock);
    renderApp(<Sidebar />);
    await user.click(await screen.findByRole('button', { name: 'End the session ian-laptop/shell-1: the program in it stops' }));
    await answer(user, /^End the session ian-laptop\/shell-1\?/, 'End session');
    await waitFor(() => expect(mock.log.find((l) => l.op === 'session.close')?.params).toEqual({ workspace: WORKSPACE.id, session: 's_1a00000000000003' }));
    expect(notices.get().some((n) => /several workspaces/.test(n.text))).toBe(false);
  });

  it('an older smurg here ends only its own sessions', async () => {
    const { renderApp } = await withApp(new MockTransport({ api5: true }));
    renderApp(<Sidebar />);
    const there = await screen.findByRole('button', { name: 'End the session mei-mbp/checkout: the program in it stops' });
    expect(there.title).toBe('The smurg on this computer is older than this app: update it.');
    expect((screen.getByRole('button', { name: 'End the session ian-laptop/api: the program in it stops' }) as HTMLButtonElement).disabled).toBe(false);
  });
});

describe('the pane', () => {
  it('has End for a session on another computer', async () => {
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
    const { renderApp, services } = await withApp();
    renderApp(<App />);
    act(() => services.ui.set((s) => ({ ...s, panes: [{ machine: M.mei, session: 's_2b00000000000001' }], focused: 0 })));
    const pane = await screen.findByRole('region', { name: /mei-mbp\/checkout/ });
    const end = within(pane).getByRole('button', { name: 'End session' });
    expect((end as HTMLButtonElement).disabled).toBe(false);
    expect(end.title).toBe('End the session mei-mbp/checkout: the program in it stops');
  });
});

describe('removing a workspace from this computer', () => {
  it('asks exactly what happens, refuses while sessions run, then ends them', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    workspaceTab.set('workspace');
    renderApp(<WorkspaceSettings />);
    await user.click(await screen.findByRole('button', { name: 'Remove this workspace from this computer' }));
    const ask = await answer(user, /^Remove the workspace checkout-app from this computer\?/, 'Remove this workspace from this computer');
    expect(ask.textContent).toMatch(/The workspace ends for all \d+ members: nobody can invite or be added any more; their computers keep their folders/);
    expect(ask.textContent).toMatch(/Kept: the folder \/home\/ian\/src\/checkout-app, the files in it, its git worktrees/);
    const again = await answer(user, /^Sessions still run in checkout-app/, 'End them and remove');
    expect(again.textContent).toMatch(/still run in this workspace: api, codex-1, review, shell-1/);
    await said(/^Removed the workspace checkout-app from this computer; its folder was left as it is\. It ended for every member/);
    const calls = mock.log.filter((l) => l.op === 'workspace.remove').map((l) => l.params);
    expect(calls).toEqual([{ workspace: WORKSPACE.id }, { workspace: WORKSPACE.id, force: true }]);
    await waitFor(() => expect(services.model.status.get()?.workspaces).toEqual([]));
  });

  it('a removed computer is told so and can clear it', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    mock.workspaces = [{ ...WORKSPACE, owner: false, gone: 'ended' }];
    mock.sessions = { [M.ianLaptop]: [] };
    const { renderApp } = await withApp(mock);
    renderApp(<ConnectionBanner />);
    expect(await screen.findByText('The workspace checkout-app ended')).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Remove this workspace from this computer' }));
    const ask = await answer(user, /^Remove the workspace checkout-app/, 'Remove this workspace from this computer');
    expect(ask.textContent).toMatch(/no longer part of the workspace: nobody else is told/);
    await said(/^Removed the workspace checkout-app from this computer/);
    expect(mock.log.filter((l) => l.op === 'workspace.remove')).toHaveLength(1);
  });
});
