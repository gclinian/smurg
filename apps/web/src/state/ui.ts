// What the person has on screen: up to four terminal panes side by side, the selected session, the main view and
// the side drawer. Pure transitions (tested), held in one store.
import type { MachineId, SessionId } from '../api/generated/index.ts';
import { createStore } from './store.ts';

export interface PaneRef {
  readonly machine: MachineId;
  readonly session: SessionId;
}

/**
 * `settings`: the person's own settings (account, computers, language and look), a page of its own with no workspace
 * around it. `workspace`: the settings of the workspace on screen, beside its sidebar.
 */
export type MainView = 'terminals' | 'code' | 'settings' | 'workspace';
/** The views that are opened over the terminals or code mode, and closed back to them. */
export type OverView = 'settings' | 'workspace';

export function isOverView(view: MainView): view is OverView {
  return view === 'settings' || view === 'workspace';
}
export type Drawer = 'inbox' | 'mail' | 'tasks' | null;

export interface UiState {
  readonly panes: readonly PaneRef[];
  /** Index into `panes` of the pane that new sessions replace and keyboard focus returns to. */
  readonly focused: number;
  /** The session the sidebar highlights and the mail drawer shows. */
  readonly selected: PaneRef | null;
  readonly view: MainView;
  /** The view Settings (or the workspace's settings) was opened over: closing them goes back to it. */
  readonly under: Exclude<MainView, OverView>;
  readonly drawer: Drawer;
  /** The machine code mode shows (this machine when null). */
  readonly codeMachine: MachineId | null;
  readonly newSession: { readonly open: boolean; readonly machine: MachineId | null };
  /**
   * Counts the times the person asked for a terminal (opened or picked a session, went to a pane by its shortcut):
   * the focused pane takes the keyboard when it changes (TerminalPane), unless a dialog or a field is in use.
   */
  readonly keyboardRequest: number;
}

export const MAX_PANES = 4;

export const initialUi: UiState = {
  panes: [],
  focused: 0,
  selected: null,
  view: 'terminals',
  under: 'terminals',
  drawer: null,
  codeMachine: null,
  newSession: { open: false, machine: null },
  keyboardRequest: 0,
};

const same = (a: PaneRef, b: PaneRef): boolean => a.machine === b.machine && a.session === b.session;

/**
 * Shows a session. Already open: it is focused. `beside`: a new pane (up to four; with four the focused one is
 * replaced). Otherwise it replaces the focused pane (or becomes the first).
 */
export function openSession(state: UiState, ref: PaneRef, options: { beside?: boolean } = {}): UiState {
  const base = { ...state, selected: ref, view: 'terminals' as const, keyboardRequest: state.keyboardRequest + 1 };
  const existing = state.panes.findIndex((p) => same(p, ref));
  if (existing >= 0) return { ...base, focused: existing };
  if (state.panes.length === 0) return { ...base, panes: [ref], focused: 0 };
  if (options.beside && state.panes.length < MAX_PANES) return { ...base, panes: [...state.panes, ref], focused: state.panes.length };
  const focused = Math.min(state.focused, state.panes.length - 1);
  const panes = [...state.panes];
  panes[focused] = ref;
  return { ...base, panes, focused };
}

export function closePane(state: UiState, index: number): UiState {
  if (index < 0 || index >= state.panes.length) return state;
  const panes = state.panes.filter((_, i) => i !== index);
  const focused = Math.max(0, Math.min(state.focused > index ? state.focused - 1 : state.focused, panes.length - 1));
  const selected = panes[focused] ?? null;
  return { ...state, panes, focused, selected };
}

/** `keyboard`: the pane's terminal also takes the keyboard (not for a click in the pane, which places it itself). */
export function focusPane(state: UiState, index: number, options: { keyboard?: boolean } = {}): UiState {
  const pane = state.panes[index];
  if (!pane) return state;
  const keyboardRequest = options.keyboard === false ? state.keyboardRequest : state.keyboardRequest + 1;
  return { ...state, focused: index, selected: pane, view: 'terminals', keyboardRequest };
}

/** A session that no longer exists anywhere leaves its pane. */
export function dropMissing(state: UiState, exists: (ref: PaneRef) => boolean): UiState {
  if (state.panes.every(exists)) return state;
  let next = state;
  for (let i = state.panes.length - 1; i >= 0; i--) if (!exists(state.panes[i] as PaneRef)) next = closePane(next, i);
  return next;
}

/** The panes of a workspace as they are remembered between runs of the app (pane-memory.ts). */
export interface SavedPanes {
  readonly panes: readonly PaneRef[];
  readonly focused: number;
}

export function savedPanesOf(state: UiState): SavedPanes {
  return { panes: state.panes, focused: state.focused };
}

/**
 * The panes of a workspace that was just opened: the remembered ones whose sessions still run, in their order (at
 * most four), the focus where it was when that pane is still there. Replaces the panes of a workspace left before.
 * Asks for no keyboard: the app was started, nobody picked a terminal.
 */
export function restorePanes(state: UiState, saved: SavedPanes | null, exists: (ref: PaneRef) => boolean): UiState {
  const all = saved?.panes ?? [];
  const panes: PaneRef[] = [];
  let focused = 0;
  all.forEach((ref, i) => {
    if (panes.length >= MAX_PANES || !exists(ref) || panes.some((p) => same(p, ref))) return;
    if (i === saved?.focused) focused = panes.length;
    panes.push(ref);
  });
  return { ...state, panes, focused, selected: panes[focused] ?? null };
}

export function toggleDrawer(state: UiState, drawer: Exclude<Drawer, null>): UiState {
  return { ...state, drawer: state.drawer === drawer ? null : drawer };
}

/**
 * The top bar's Code and Settings buttons and the sidebar's workspace settings: a press shows the view, the next
 * press goes back to where the person was (from code to the terminals; from either settings to the view they were
 * opened over).
 */
export function toggleView(state: UiState, view: Exclude<MainView, 'terminals'>): UiState {
  if (state.view === view) return { ...state, view: isOverView(view) ? state.under : 'terminals' };
  return { ...state, view, under: isOverView(state.view) ? state.under : isOverView(view) ? state.view : state.under };
}

export function createUiStore() {
  return createStore<UiState>(initialUi);
}
