import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import type { SessionInfo } from '../api/generated/index.ts';
import * as fx from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { TransportError } from '../api/transport.ts';
import type { AppServices } from '../app/context.tsx';
import { withApp } from '../testing/render.tsx';
import { NewSessionDialog, defaultName } from './NewSessionDialog.tsx';

const named = (name: string, status: SessionInfo['status'] = 'idle'): SessionInfo => ({
  id: `s_${name}`,
  name,
  machine: 'm',
  kind: name.startsWith('shell') ? 'shell' : 'claude',
  status,
  title: null,
  folder: 'f',
  branch: null,
  created_at: 0,
  cols: 80,
  rows: 24,
});

describe('the new-session dialog', () => {
  it('suggests the name the daemon will give: one more than the highest, ended sessions too', () => {
    expect(defaultName('claude', [])).toBe('claude-1');
    expect(defaultName('claude', [named('claude-1')])).toBe('claude-2');
    expect(defaultName('claude', [named('claude-1'), named('claude-4', 'exited'), named('claude-x'), named('shell-7')])).toBe('claude-5');
    expect(defaultName('shell', [named('claude-3')])).toBe('shell-1');
    // Codex and Antigravity sessions are named after their commands.
    expect(defaultName('codex', [named('claude-3')])).toBe('codex-1');
    expect(defaultName('antigravity', [named('agy-1'), named('codex-2')])).toBe('agy-2');
  });

  it('opens with the focus where the person chooses (not on its close button), and the start asks for the keyboard', async () => {
    const user = userEvent.setup();
    const { renderApp, services, mock } = await withApp();
    renderApp(<NewSessionDialog />);
    act(() => services.ui.set((s) => ({ ...s, newSession: { open: true, machine: null } })));
    const dialog = await screen.findByRole('dialog', { name: 'New session' });
    expect(document.activeElement).toBe(screen.getByRole('radio', { name: 'Claude Code' }));
    expect(document.activeElement).not.toBe(screen.getByRole('button', { name: 'Close' }));
    // The demo machine has api, review, shell-1 and codex-1.
    expect((screen.getByRole('textbox', { name: 'Name' }) as HTMLInputElement).placeholder).toBe('claude-1');
    await user.click(screen.getByRole('radio', { name: 'Shell' }));
    expect((screen.getByRole('textbox', { name: 'Name' }) as HTMLInputElement).placeholder).toBe('shell-2');
    const before = services.ui.get().keyboardRequest;
    await user.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'session.start')).toBe(true));
    await waitFor(() => expect(services.ui.get().newSession.open).toBe(false));
    expect(services.ui.get().keyboardRequest).toBe(before + 1);
    expect(dialog.isConnected).toBe(false);
  });

  it('offers the agents this computer found, with its default agent picked; the title is for Claude Code only', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport({ agents: ['claude', 'codex'] });
    mock.defaultAgent = 'codex';
    const { renderApp, services } = await withApp(mock);
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui);
    expect(screen.getAllByRole('radio').map((r) => r.parentElement?.textContent)).toEqual(['Claude Code', 'Codex', 'Shell']);
    expect(screen.getByRole('radio', { name: 'Codex' })).toHaveProperty('checked', true);
    expect(screen.queryByRole('textbox', { name: 'Title' })).toBeNull();
    expect(screen.getByText(/^The codex command in a terminal/)).toBeTruthy();
    expect((screen.getByRole('textbox', { name: 'Name' }) as HTMLInputElement).placeholder).toBe('codex-2');
    await user.click(screen.getByRole('radio', { name: 'Claude Code' }));
    expect(screen.getByRole('textbox', { name: 'Title' })).toBeTruthy();
  });

  it('asks for Codex and Antigravity by name, without a title', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui);
    expect(screen.getAllByRole('radio').map((r) => r.parentElement?.textContent)).toEqual(['Claude Code', 'Codex', 'Antigravity', 'Shell']);
    await user.type(screen.getByRole('textbox', { name: 'Title' }), 'Not for Antigravity');
    await user.click(screen.getByRole('radio', { name: 'Antigravity' }));
    await user.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'session.start')).toBe(true));
    const params = mock.log.find((l) => l.op === 'session.start')?.params as Record<string, unknown>;
    expect(params).toMatchObject({ kind: 'claude', agent: 'antigravity' });
    expect(params).not.toHaveProperty('title');
    const started = mock.sessions[fx.M.ianLaptop]?.at(-1);
    expect(started).toMatchObject({ name: 'agy-1', agent: 'antigravity' });
  });

  it('names Claude Code too to a daemon with agents (left out, it would start its default agent)', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    mock.defaultAgent = 'codex';
    const { renderApp, services } = await withApp(mock);
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui);
    await user.click(screen.getByRole('radio', { name: 'Claude Code' }));
    await user.type(screen.getByRole('textbox', { name: 'Title' }), 'Refunds');
    await user.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'session.start')).toBe(true));
    expect(mock.log.find((l) => l.op === 'session.start')?.params).toMatchObject({ kind: 'claude', agent: 'claude', title: 'Refunds' });
  });

  it('offers only Claude Code on a computer whose smurg has no other agents, and sends it no agent', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp(new MockTransport({ api3: true }));
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui);
    expect(screen.getAllByRole('radio').map((r) => r.parentElement?.textContent)).toEqual(['Claude Code', 'Shell']);
    expect(screen.getByRole('radio', { name: 'Claude Code' })).toHaveProperty('checked', true);
    await user.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => expect(mock.log.some((l) => l.op === 'session.start')).toBe(true));
    const params = mock.log.find((l) => l.op === 'session.start')?.params as Record<string, unknown>;
    expect(params['kind']).toBe('claude');
    expect(params).not.toHaveProperty('agent');
  });

  it('offers all three agents on another machine (its own smurg refuses one it lacks), Claude Code first', async () => {
    const { renderApp, services } = await withApp();
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui, fx.M.mei);
    expect(screen.getAllByRole('radio').map((r) => r.parentElement?.textContent)).toEqual(['Claude Code', 'Codex', 'Antigravity', 'Shell']);
    expect(screen.getByRole('radio', { name: 'Claude Code' })).toHaveProperty('checked', true);
  });

  it('shows the daemon’s own words when the plugin is not installed for that agent', async () => {
    const user = userEvent.setup();
    const { renderApp, mock, services } = await withApp();
    const text = 'the smurg plugin is not installed in Codex on this machine (or is of another smurg version): run `smurg setup` first';
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) =>
      op === 'session.start' ? Promise.reject(new TransportError('conflict', text)) : original(op as never, params as never)) as typeof mock.request);
    renderApp(<NewSessionDialog />);
    await openDialog(services.ui);
    await user.click(screen.getByRole('radio', { name: 'Codex' }));
    await user.click(screen.getByRole('button', { name: 'Start' }));
    expect((await screen.findByRole('alert')).textContent).toBe(text);
    expect(services.ui.get().newSession.open).toBe(true);
  });
});

/** Opens the dialog (for a machine, else this one) through the app's state, as the sidebar does. */
async function openDialog(ui: AppServices['ui'], machine: string | null = null): Promise<void> {
  act(() => ui.set((s) => ({ ...s, newSession: { open: true, machine } })));
  await screen.findByRole('dialog', { name: 'New session' });
}
