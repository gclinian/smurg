import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { DAMAGED_WORKSPACE, WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { withApp } from '../testing/render.tsx';
import { ConnectionBanner } from './App.tsx';

describe('the workspace banner', () => {
  it('a damaged workspace: which file, nothing deleted, and nothing is loaded for it', async () => {
    const mock = new MockTransport();
    mock.workspaces = [{ ...DAMAGED_WORKSPACE }];
    const { renderApp, services } = await withApp(mock);
    renderApp(<ConnectionBanner />);
    const banner = screen.getByRole('alert');
    expect(banner.textContent).toContain('The workspace old-prototype cannot be used');
    expect(banner.textContent).toContain('roster.bin: the signature does not verify');
    expect(banner.textContent).toContain('Nothing was deleted.');
    // Only the account's computers are followed (they belong to no workspace).
    expect(mock.log.some((l) => l.op === 'members' || (l.op === 'subscribe' && JSON.stringify(l.params) !== '{"topics":["computers"]}'))).toBe(false);
    expect(services.model.load.get().state).toBe('ready');
  });

  it('problems of a workspace are listed until dismissed', async () => {
    const user = userEvent.setup();
    const mock = new MockTransport();
    mock.workspaces = [{ ...WORKSPACE, problems: ['inbox.json was damaged and set aside as inbox.json.damaged-1'] }];
    const { renderApp } = await withApp(mock);
    renderApp(<ConnectionBanner />);
    expect(screen.getByText('smurg found problems in checkout-app')).toBeTruthy();
    expect(screen.getByText('inbox.json was damaged and set aside as inbox.json.damaged-1')).toBeTruthy();
    expect(screen.getByText(/nothing was deleted/)).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Dismiss' }));
    await waitFor(() => expect(screen.queryByText('smurg found problems in checkout-app')).toBeNull());
  });
});
