import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import type { SessionInfo } from '../api/generated/index.ts';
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
  });

  it('opens with the focus where the person chooses (not on its close button), and the start asks for the keyboard', async () => {
    const user = userEvent.setup();
    const { renderApp, services, mock } = await withApp();
    renderApp(<NewSessionDialog />);
    act(() => services.ui.set((s) => ({ ...s, newSession: { open: true, machine: null } })));
    const dialog = await screen.findByRole('dialog', { name: 'New session' });
    expect(document.activeElement).toBe(screen.getByRole('radio', { name: 'Claude Code' }));
    expect(document.activeElement).not.toBe(screen.getByRole('button', { name: 'Close' }));
    // The demo machine has api, review and shell-1.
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
});
