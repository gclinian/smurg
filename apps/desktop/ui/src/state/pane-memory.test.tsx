import { act, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { M, WORKSPACE } from '../api/mock/fixtures.ts';
import { usePaneMemory } from '../app/App.tsx';
import { withApp } from '../testing/render.tsx';
import { readPanes, writePanes } from './pane-memory.ts';
import { initialUi, openSession, restorePanes } from './ui.ts';

const ref = (machine: string, session: string) => ({ machine, session });

function Memory() {
  usePaneMemory();
  return null;
}

describe('the panes of a workspace are remembered', () => {
  it('restores the remembered panes whose sessions still run, in order, with the focus, and asks for no keyboard', () => {
    const saved = { panes: [ref('m', 'a'), ref('m', 'gone'), ref('m', 'b')], focused: 2 };
    const s = restorePanes(openSession(initialUi, ref('m', 'old')), saved, (r) => r.session !== 'gone');
    expect(s.panes).toEqual([ref('m', 'a'), ref('m', 'b')]);
    expect(s.focused).toBe(1);
    expect(s.selected).toEqual(ref('m', 'b'));
    expect(s.keyboardRequest).toBe(1);
    expect(restorePanes(s, null, () => true).panes).toEqual([]);
  });

  it('reads back only what it wrote, per workspace, and ignores anything else', () => {
    writePanes('ws_a', { panes: [ref('m', 'a')], focused: 0 });
    expect(readPanes('ws_a')).toEqual({ panes: [ref('m', 'a')], focused: 0 });
    expect(readPanes('ws_b')).toBeNull();
    localStorage.setItem('smurg.panes.ws_c', '{"panes":[{"machine":1},{"machine":"m","session":"s","x":"y"}],"focused":"0"}');
    expect(readPanes('ws_c')).toEqual({ panes: [ref('m', 's')], focused: 0 });
    localStorage.setItem('smurg.panes.ws_d', 'not json');
    expect(readPanes('ws_d')).toBeNull();
  });

  it('brings the panes back when the app starts again, and remembers every change', async () => {
    // The last run had the review session and an ended one open, the review focused.
    writePanes(WORKSPACE.id, { panes: [ref(M.ianLaptop, 's_1a00000000000002'), ref(M.ravi, 's_3c00000000000002'), ref(M.ianLaptop, 's_1a00000000000003')], focused: 0 });
    const { renderApp, services } = await withApp();
    renderApp(<Memory />);
    await waitFor(() => expect(services.ui.get().panes).toEqual([ref(M.ianLaptop, 's_1a00000000000002'), ref(M.ianLaptop, 's_1a00000000000003')]));
    expect(services.ui.get().focused).toBe(0);
    act(() => services.ui.set((s) => openSession(s, ref(M.mei, 's_2b00000000000001'), { beside: true })));
    expect(readPanes(WORKSPACE.id)).toEqual({ panes: [ref(M.ianLaptop, 's_1a00000000000002'), ref(M.ianLaptop, 's_1a00000000000003'), ref(M.mei, 's_2b00000000000001')], focused: 2 });
  });
});
