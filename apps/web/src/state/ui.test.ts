import { describe, expect, it } from 'vitest';
import { MAX_PANES, closePane, dropMissing, focusPane, initialUi, openSession, toggleDrawer, toggleView } from './ui.ts';

const ref = (n: number) => ({ machine: 'm', session: `s_${n}` });

describe('panes', () => {
  it('opens the first session, replaces the focused pane, or adds one beside', () => {
    let s = openSession(initialUi, ref(1));
    expect(s.panes).toEqual([ref(1)]);
    s = openSession(s, ref(2));
    expect(s.panes).toEqual([ref(2)]);
    s = openSession(s, ref(3), { beside: true });
    expect(s.panes).toEqual([ref(2), ref(3)]);
    expect(s.focused).toBe(1);
    expect(s.selected).toEqual(ref(3));
  });

  it('asks for the keyboard when a session is opened or picked, not when a pane is clicked', () => {
    let s = openSession(initialUi, ref(1));
    expect(s.keyboardRequest).toBe(1);
    s = openSession(s, ref(2), { beside: true });
    s = openSession(s, ref(1));
    expect(s.keyboardRequest).toBe(3);
    expect(s.focused).toBe(0);
    s = focusPane(s, 1);
    expect(s.keyboardRequest).toBe(4);
    s = focusPane(s, 0, { keyboard: false });
    expect([s.focused, s.keyboardRequest]).toEqual([0, 4]);
  });

  it('focuses a session that is already open instead of opening it twice', () => {
    let s = openSession(openSession(initialUi, ref(1)), ref(2), { beside: true });
    s = openSession(s, ref(1), { beside: true });
    expect(s.panes).toHaveLength(2);
    expect(s.focused).toBe(0);
  });

  it('holds at most four; the fifth replaces the focused one', () => {
    let s = initialUi;
    for (let i = 1; i <= MAX_PANES; i++) s = openSession(s, ref(i), { beside: true });
    s = focusPane(s, 1);
    s = openSession(s, ref(9), { beside: true });
    expect(s.panes).toEqual([ref(1), ref(9), ref(3), ref(4)]);
  });

  it('closing keeps the focus on a neighbour', () => {
    let s = initialUi;
    for (let i = 1; i <= 3; i++) s = openSession(s, ref(i), { beside: true });
    s = closePane(s, 2);
    expect(s.panes).toEqual([ref(1), ref(2)]);
    expect(s.focused).toBe(1);
    s = closePane(focusPane(s, 1), 0);
    expect(s.panes).toEqual([ref(2)]);
    expect(s.focused).toBe(0);
    expect(closePane(s, 5)).toBe(s);
  });

  it('drops panes whose session is gone', () => {
    let s = openSession(openSession(initialUi, ref(1)), ref(2), { beside: true });
    s = dropMissing(s, (r) => r.session !== 's_1');
    expect(s.panes).toEqual([ref(2)]);
    expect(dropMissing(s, () => true)).toBe(s);
  });

  it('toggles a drawer', () => {
    const s = toggleDrawer(initialUi, 'inbox');
    expect(s.drawer).toBe('inbox');
    expect(toggleDrawer(s, 'mail').drawer).toBe('mail');
    expect(toggleDrawer(s, 'inbox').drawer).toBeNull();
  });

  it('Code and Settings are toggles: the second press goes back to where the person was', () => {
    const code = toggleView(initialUi, 'code');
    expect(code.view).toBe('code');
    expect(toggleView(code, 'code').view).toBe('terminals');
    // Settings over code mode: closing them shows code mode again, and from there the terminals.
    const settings = toggleView(code, 'settings');
    expect(settings.view).toBe('settings');
    expect(toggleView(settings, 'settings').view).toBe('code');
    expect(toggleView(toggleView(initialUi, 'settings'), 'settings').view).toBe('terminals');
    // Code from Settings: Settings are left, and the next press of Code shows the terminals.
    const fromSettings = toggleView(toggleView(initialUi, 'settings'), 'code');
    expect(fromSettings.view).toBe('code');
    expect(toggleView(fromSettings, 'code').view).toBe('terminals');
    // A session picked while Settings show is shown at once (openSession), and Settings open over it again.
    const picked = openSession(settings, ref(1));
    expect(picked.view).toBe('terminals');
    expect(toggleView(toggleView(picked, 'settings'), 'settings').view).toBe('terminals');
  });

  it('the workspace’s settings open over a view and close back to it, also by way of Settings', () => {
    const code = toggleView(initialUi, 'code');
    const workspace = toggleView(code, 'workspace');
    expect(workspace.view).toBe('workspace');
    expect(toggleView(workspace, 'workspace').view).toBe('code');
    // Settings opened from the workspace's settings: closing them shows what was under both.
    const settings = toggleView(workspace, 'settings');
    expect(settings.view).toBe('settings');
    expect(toggleView(settings, 'settings').view).toBe('code');
    // A session picked while they show is shown at once.
    expect(openSession(toggleView(initialUi, 'workspace'), ref(1)).view).toBe('terminals');
  });
});
