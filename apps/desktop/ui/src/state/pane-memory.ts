// The terminal panes of each workspace, remembered in the page's storage between runs of the app: which sessions
// were open, in which order, and which one had the focus. The key has the workspace's id, so two workspaces (and two
// smurg homes that share the webview's storage) do not mix. What is read back is checked, never trusted.
import type { WorkspaceId } from '../api/generated/index.ts';
import { MAX_PANES, type PaneRef, type SavedPanes } from './ui.ts';

const PREFIX = 'smurg.panes.';

export function readPanes(workspace: WorkspaceId): SavedPanes | null {
  let raw: string | null = null;
  try {
    raw = globalThis.localStorage?.getItem(PREFIX + workspace) ?? null;
  } catch {
    return null;
  }
  if (raw === null) return null;
  try {
    const value = JSON.parse(raw) as unknown;
    if (typeof value !== 'object' || value === null) return null;
    const { panes, focused } = value as { panes?: unknown; focused?: unknown };
    if (!Array.isArray(panes)) return null;
    const refs: PaneRef[] = panes
      .filter((p): p is PaneRef => typeof p === 'object' && p !== null && typeof (p as PaneRef).machine === 'string' && typeof (p as PaneRef).session === 'string')
      .slice(0, MAX_PANES)
      .map((p) => ({ machine: p.machine, session: p.session }));
    return { panes: refs, focused: typeof focused === 'number' && Number.isInteger(focused) ? focused : 0 };
  } catch {
    return null;
  }
}

export function writePanes(workspace: WorkspaceId, saved: SavedPanes): void {
  try {
    globalThis.localStorage?.setItem(PREFIX + workspace, JSON.stringify({ panes: saved.panes.map((p) => ({ machine: p.machine, session: p.session })), focused: saved.focused }));
  } catch {
    // storage unavailable: the panes are not remembered this time
  }
}
