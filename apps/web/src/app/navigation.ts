// Where the top bar's buttons, the sidebar's buttons, the account menu and the shortcuts lead: the home page of the
// hosted page, code mode, Settings (the person's own: a page with no workspace around it) and the settings of the
// workspace on screen. Code and both settings are toggles: the second press goes back to where the person was
// (state/ui.ts toggleView; Settings opened from the home page goes back to the home page).
import { useCallback, useMemo } from 'react';
import type { MachineId, WorkspaceId } from '../api/generated/index.ts';
import { isOverView, toggleView } from '../state/ui.ts';
import { backFromSettings, forgetSettingsOrigin, homeOpen, leaveHomeForSettings } from '../web/home-state.ts';
import { useApp } from './context.tsx';

export interface Navigation {
  /** The hosted page's home (the list of workspaces). */
  home(): void;
  /** Code mode, or back to the terminals when it is showing. */
  code(): void;
  /** Settings, or back to what was showing before them. */
  settings(): void;
  /** Settings, from wherever (the account menu). */
  openSettings(): void;
  /** The settings of the workspace on screen, or back to what was showing before them. */
  workspaceSettings(): void;
  /** The terminals. */
  terminals(): void;
}

export function useNavigation(): Navigation {
  const { ui } = useApp();
  return useMemo<Navigation>(() => {
    const openSettings = (): void => {
      if (ui.get().view === 'settings') return;
      leaveHomeForSettings();
      ui.set((s) => toggleView(s, 'settings'));
    };
    return {
      home() {
        forgetSettingsOrigin();
        homeOpen.set(true);
        ui.set((s) => ({ ...s, view: isOverView(s.view) ? s.under : s.view, drawer: null }));
      },
      code() {
        forgetSettingsOrigin();
        homeOpen.set(false);
        ui.set((s) => toggleView(s, 'code'));
      },
      settings() {
        if (ui.get().view !== 'settings') return openSettings();
        ui.set((s) => toggleView(s, 'settings'));
        backFromSettings();
      },
      openSettings,
      workspaceSettings() {
        forgetSettingsOrigin();
        homeOpen.set(false);
        ui.set((s) => toggleView(s, 'workspace'));
      },
      terminals() {
        forgetSettingsOrigin();
        homeOpen.set(false);
        ui.set((s) => ({ ...s, view: 'terminals' }));
      },
    };
  }, [ui]);
}

/**
 * Opens a workspace of the home page through a computer of the account (`machine`), or as this browser itself
 * (null); without a workspace, the computer alone (its own welcome page: it is in no workspace yet).
 */
export function useOpenWorkspace(): (machine: MachineId | null, workspace?: WorkspaceId) => void {
  const { views } = useApp();
  return useCallback(
    (machine, workspace) => {
      forgetSettingsOrigin();
      homeOpen.set(false);
      views.open(machine, workspace);
      // Its terminals, also when Settings were last showing there.
      views.current.get().ui.set((s) => (isOverView(s.view) ? { ...s, view: s.under } : s));
    },
    [views],
  );
}
