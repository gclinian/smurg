// What the person has on screen: up to four terminal panes side by side, the selected session, the main view and
// the side drawer. Pure transitions (tested), held in one store.
import type { MachineId, SessionId } from '../api/generated/index.ts';
import { createStore } from './store.ts';

export interface PaneRef {
  readonly machine: MachineId;
  readonly session: SessionId;
}

export type MainView = 'terminals' | 'code' | 'settings';
export type Drawer = 'inbox' | 'mail' | 'tasks' | null;

export interface UiState {
  readonly panes: readonly PaneRef[];
  /** Index into `panes` of the pane that new sessions replace and keyboard focus returns to. */
  readonly focused: number;
  /** The session the sidebar highlights and the mail drawer shows. */
  readonly selected: PaneRef | null;
  readonly view: MainView;
  readonly drawer: Drawer;
  /** The machine code mode shows (this machine when null). */
  readonly codeMachine: MachineId | null;
  readonly newSession: { readonly open: boolean; readonly machine: MachineId | null };
}

export const MAX_PANES = 4;

export const initialUi: UiState = {
  panes: [],
  focused: 0,
  selected: null,
  view: 'terminals',
  drawer: null,
  codeMachine: null,
  newSession: { open: false, machine: null },
};

const same = (a: PaneRef, b: PaneRef): boolean => a.machine === b.machine && a.session === b.session;

/**
 * Shows a session. Already open: it is focused. `beside`: a new pane (up to four; with four the focused one is
 * replaced). Otherwise it replaces the focused pane (or becomes the first).
 */
export function openSession(state: UiState, ref: PaneRef, options: { beside?: boolean } = {}): UiState {
  const base = { ...state, selected: ref, view: 'terminals' as const };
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

export function focusPane(state: UiState, index: number): UiState {
  const pane = state.panes[index];
  if (!pane) return state;
  return { ...state, focused: index, selected: pane, view: 'terminals' };
}

/** A session that no longer exists anywhere leaves its pane. */
export function dropMissing(state: UiState, exists: (ref: PaneRef) => boolean): UiState {
  if (state.panes.every(exists)) return state;
  let next = state;
  for (let i = state.panes.length - 1; i >= 0; i--) if (!exists(state.panes[i] as PaneRef)) next = closePane(next, i);
  return next;
}

export function toggleDrawer(state: UiState, drawer: Exclude<Drawer, null>): UiState {
  return { ...state, drawer: state.drawer === drawer ? null : drawer };
}

export function createUiStore() {
  return createStore<UiState>(initialUi);
}
