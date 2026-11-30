import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MockTransport } from '../../api/mock/mock-transport.ts';
import { isWebAddress, openUrl } from '../../api/open-url.ts';
import { withApp } from '../../testing/render.tsx';
import { AccountSection } from './Settings.tsx';

afterEach(() => {
  vi.restoreAllMocks();
});

describe('opening an address in the browser', () => {
  it('in the desktop app through the shell’s open_url command, elsewhere with window.open; only web addresses', async () => {
    const invoke = vi.fn(async () => null);
    await openUrl('https://relay.smurg.ai/device', { tauri: true, invoke });
    expect(invoke).toHaveBeenCalledWith('open_url', { url: 'https://relay.smurg.ai/device' });
    const open = vi.fn();
    await openUrl('https://relay.smurg.ai/device', { tauri: false, open });
    expect(open).toHaveBeenCalledWith('https://relay.smurg.ai/device');
    await expect(openUrl('file:///etc/passwd', { tauri: true, invoke })).rejects.toThrow();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(isWebAddress('javascript:alert(1)')).toBe(false);
  });
});

describe('the relay’s device login', () => {
  it('says to compare the code, opens and copies the address, and can be cancelled', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport({ empty: true });
    const { renderApp } = await withApp(mock);
    // The login waits in the browser until the test says otherwise.
    const original = mock.request.bind(mock);
    vi.spyOn(mock, 'request').mockImplementation(((op: string, params: unknown) => (op === 'login.wait' ? new Promise(() => {}) : original(op as never, params as never))) as typeof mock.request);
    const opened = vi.spyOn(window, 'open').mockImplementation(() => null);
    renderApp(<AccountSection />);
    await user.click(screen.getByRole('button', { name: 'Log in' }));
    await screen.findByText('KQXW-8371');
    expect(screen.getByText('Check that the page shows this code, then confirm on the page:')).toBeTruthy();
    expect(screen.queryByText(/enter the code/i)).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Open in the browser' }));
    expect(opened).toHaveBeenCalledWith('https://relay.smurg.ai/device', '_blank', 'noopener');
    expect(screen.getByRole('button', { name: 'Copy the address' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByText('KQXW-8371')).toBeNull());
    expect(screen.getByRole('button', { name: 'Log in' })).toBeTruthy();
    // The daemon is told to give the login up, so the old code cannot log anybody in later.
    expect(vi.mocked(mock.request).mock.calls.some(([op]) => (op as string) === 'login.cancel')).toBe(true);
  });
});
