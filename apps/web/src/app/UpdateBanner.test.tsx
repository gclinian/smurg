import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { TransportError, type UpdateInfo } from '../api/transport.ts';
import { Settings, settingsTab } from '../screens/settings/Settings.tsx';
import { notices } from '../state/notices.ts';
import { UPDATE_CHECK_MS, autoUpdateCheck, isOlder, laterVersion, parseVersion, setAutoUpdateCheck, updateCheck } from '../state/update.ts';
import { withApp } from '../testing/render.tsx';
import { DaemonBanner, UpdateBanner, useUpdateCheck } from './UpdateBanner.tsx';

const NEWER: UpdateInfo = {
  current: '0.8.5',
  newest: '0.8.6',
  available: true,
  download: 'https://smurg.ai/download/smurg-desktop-darwin-arm64.dmg',
  notes: 'https://github.com/gclinian/smurg/releases/tag/v0.8.6',
};
const SAME: UpdateInfo = { ...NEWER, newest: '0.8.5', available: false, notes: 'https://github.com/gclinian/smurg/releases/tag/v0.8.5' };

/** What App mounts for the update: the schedule and the two banners. */
function Harness() {
  useUpdateCheck();
  return (
    <>
      <UpdateBanner />
      <DaemonBanner />
    </>
  );
}

/** The mock as the desktop app: it knows the app's version and answers the check with `answer`. */
async function desktop(answer: UpdateInfo | TransportError, options: { daemon?: string } = {}) {
  const mock = new MockTransport();
  mock.appVersionAnswer = '0.8.5';
  mock.daemonVersion = options.daemon ?? '0.8.5';
  mock.updateAnswer = answer;
  return withApp(mock);
}

/** Lets the app learn its version, then moves the clock past the first check. */
async function firstCheck(): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.first + 10);
  });
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  settingsTab.set('grants');
});

describe('versions', () => {
  it('compare as three numbers', () => {
    expect(parseVersion('0.8.12')).toEqual([0, 8, 12]);
    expect(parseVersion('0.8.0-mock')).toEqual([0, 8, 0]);
    expect(parseVersion('0.8')).toBeNull();
    expect(isOlder('0.8.5', '0.8.6')).toBe(true);
    expect(isOlder('0.9.9', '0.10.0')).toBe(true);
    expect(isOlder('0.8.6', '0.8.6')).toBe(false);
    expect(isOlder('0.8.7', '0.8.6')).toBe(false);
    expect(isOlder('nonsense', '0.8.6')).toBe(false);
  });
});

describe('the new-version banner', () => {
  it('asks 10 s after the start and every 24 h, and shows a newer version', async () => {
    const { renderApp, mock } = await desktop(NEWER);
    vi.useFakeTimers();
    renderApp(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.first - 1000);
    });
    expect(mock.updateChecks).toBe(0);
    expect(screen.queryByText(/is available/)).toBeNull();
    await firstCheck();
    expect(mock.updateChecks).toBe(1);
    expect(screen.getByText('smurg 0.8.6 is available (this is 0.8.5).')).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every);
    });
    expect(mock.updateChecks).toBe(2);
  });

  it('Download opens the download and then says what to do; What is new opens the release', async () => {
    const opened = vi.spyOn(window, 'open').mockReturnValue(null);
    const { renderApp } = await desktop(NEWER);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    renderApp(<Harness />);
    await firstCheck();
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    await user.click(screen.getByRole('button', { name: 'What is new' }));
    expect(opened).toHaveBeenLastCalledWith(NEWER.notes, '_blank', 'noopener');
    await user.click(screen.getByRole('button', { name: 'Download' }));
    expect(opened).toHaveBeenLastCalledWith(NEWER.download, '_blank', 'noopener');
    await screen.findByText(/quit smurg, open the downloaded file and drag smurg into Applications/);
    expect(screen.getByText(/xattr -dr com\.apple\.quarantine \/Applications\/smurg\.app/)).toBeTruthy();
  });

  it('Later hides it for that version only', async () => {
    const { renderApp, mock } = await desktop(NEWER);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    renderApp(<Harness />);
    await firstCheck();
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    await user.click(screen.getByRole('button', { name: 'Later' }));
    expect(screen.queryByText(/is available/)).toBeNull();
    expect(laterVersion.get()).toBe('0.8.6');
    expect(window.localStorage.getItem('smurg.updateLater')).toBe('0.8.6');
    // The next day the same version: still hidden. Then a newer one: shown.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every);
    });
    expect(mock.updateChecks).toBe(2);
    expect(screen.queryByText(/is available/)).toBeNull();
    mock.updateAnswer = { ...NEWER, newest: '0.8.7', notes: 'https://github.com/gclinian/smurg/releases/tag/v0.8.7' };
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every);
    });
    expect(screen.getByText('smurg 0.8.7 is available (this is 0.8.5).')).toBeTruthy();
  });

  it('shows nothing when up to date, when the check fails, or outside the desktop app', async () => {
    const { renderApp, mock } = await desktop(SAME);
    vi.useFakeTimers();
    const view = renderApp(<Harness />);
    await firstCheck();
    expect(mock.updateChecks).toBe(1);
    expect(view.container.textContent).toBe('');
    mock.updateAnswer = new TransportError('unavailable', 'the newest release could not be found');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every);
    });
    expect(mock.updateChecks).toBe(2);
    expect(updateCheck.get().error).toBe('the newest release could not be found');
    expect(view.container.textContent).toBe('');
    view.unmount();

    // The bridge and the mock without an app version: never asked.
    vi.useRealTimers();
    const plain = new MockTransport();
    plain.updateAnswer = NEWER;
    const other = await withApp(plain);
    vi.useFakeTimers();
    other.renderApp(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every * 2);
    });
    expect(plain.updateChecks).toBe(0);
    expect(screen.queryByText(/is available/)).toBeNull();
  });

  it('the automatic check can be turned off', async () => {
    setAutoUpdateCheck(false);
    expect(window.localStorage.getItem('smurg.updateCheck')).toBe('off');
    const { renderApp, mock } = await desktop(NEWER);
    vi.useFakeTimers();
    renderApp(<Harness />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(UPDATE_CHECK_MS.every * 2);
    });
    expect(mock.updateChecks).toBe(0);
    expect(screen.queryByText(/is available/)).toBeNull();
    // On again: asked 10 s later.
    act(() => setAutoUpdateCheck(true));
    expect(window.localStorage.getItem('smurg.updateCheck')).toBeNull();
    await firstCheck();
    expect(mock.updateChecks).toBe(1);
  });
});

describe('the older-daemon banner', () => {
  it('names both versions, says how many sessions end, and sends stop after a yes', async () => {
    const { renderApp, mock } = await desktop(SAME, { daemon: '0.8.4' });
    renderApp(<Harness />);
    await screen.findByText('The smurg daemon on this computer still runs 0.8.4. Restart it to use 0.8.5.');
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Restart the daemon' }));
    const ask = await screen.findByRole('dialog', { name: 'Restart the smurg daemon with 0.8.5?' });
    // The demo machine runs sessions smurg started; registered ones and exited ones are not counted.
    const sessions = Object.values(mock.sessions).flat();
    const ending = (await mock.request('session.list', { workspace: mock.workspaces[0]?.id ?? null })).sessions.filter((s) => !s.external && s.status !== 'exited').length;
    expect(sessions.length).toBeGreaterThan(0);
    expect(ending).toBeGreaterThan(0);
    expect(ask.textContent).toContain(`${ending} session(s) that smurg started on this computer will end.`);
    expect(ask.textContent).toContain('joins again by itself at its next prompt');
    await user.click(within(ask).getByRole('button', { name: 'Restart the daemon' }));
    await waitFor(() => expect(mock.stops).toBe(1));
    await waitFor(() => expect(notices.get().map((n) => n.text)).toContain('The daemon was stopped. The app starts it again with smurg 0.8.5.'));
    // The shell starts its own smurg again: the daemon says the app's version and the banner goes.
    await waitFor(() => expect(screen.queryByText(/still runs 0\.8\.4/)).toBeNull());
  });

  it('nothing is stopped without a yes, and there is no banner for a daemon of the same version', async () => {
    const { renderApp, mock } = await desktop(SAME, { daemon: '0.8.4' });
    renderApp(<Harness />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole('button', { name: 'Restart the daemon' }));
    const ask = await screen.findByRole('dialog', { name: /Restart the smurg daemon/ });
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    expect(mock.stops).toBe(0);
    await user.click(screen.getByRole('button', { name: 'Later' }));
    expect(screen.queryByText(/still runs/)).toBeNull();

    const same = await desktop(SAME, { daemon: '0.8.5' });
    const view = same.renderApp(<DaemonBanner />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(view.container.textContent).toBe('');
  });
});

describe('settings: the app’s version', () => {
  it('shows the version, the last check, Check now and the automatic switch', async () => {
    const opened = vi.spyOn(window, 'open').mockReturnValue(null);
    const { renderApp, mock } = await desktop(new TransportError('unavailable', 'curl is needed'));
    settingsTab.set('account');
    renderApp(
      <>
        <Harness />
        <Settings />
      </>,
    );
    await screen.findByText('smurg 0.8.5');
    expect(screen.getByText('Not checked yet.')).toBeTruthy();
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Check now' }));
    await screen.findByText('Could not check: curl is needed');
    mock.updateAnswer = SAME;
    await user.click(screen.getByRole('button', { name: 'Check now' }));
    await screen.findByText('Up to date.');
    mock.updateAnswer = NEWER;
    await user.click(screen.getByRole('button', { name: 'Check now' }));
    await screen.findByText('smurg 0.8.6 is available.');
    const box = screen.getByRole('region', { name: 'Version of the app' });
    await user.click(within(box).getByRole('button', { name: 'Download' }));
    expect(opened).toHaveBeenLastCalledWith(NEWER.download, '_blank', 'noopener');
    expect(mock.updateChecks).toBe(3);

    const auto = screen.getByRole('switch', { name: 'Check for new versions automatically' });
    expect((auto as HTMLInputElement).checked).toBe(true);
    await user.click(auto);
    expect(autoUpdateCheck.get()).toBe(false);
    expect(window.localStorage.getItem('smurg.updateCheck')).toBe('off');
  });

  it('is not shown outside the desktop app', async () => {
    const { renderApp } = await withApp();
    settingsTab.set('account');
    renderApp(<Settings />);
    await screen.findByRole('heading', { name: 'Account' });
    expect(screen.queryByText('Version of the app')).toBeNull();
  });
});
