// Code mode's pure parts: the paths of the file tree's actions (new file, new folder, rename, delete) and the open
// tabs. Paths are relative to the folder (or worktree), `/`-separated, as `FileRef.path`. Tested in code-files.test.ts.
import type { FileRef } from '../api/generated/index.ts';

export type NameProblem = 'empty' | 'separator' | 'dots';

/** A single path segment the user typed: not empty, no separator, not `.` or `..` (the machine checks again). */
export function nameProblem(name: string): NameProblem | null {
  const trimmed = name.trim();
  if (!trimmed) return 'empty';
  if (/[/\\]/.test(trimmed)) return 'separator';
  if (trimmed === '.' || trimmed === '..') return 'dots';
  return null;
}

export const basename = (path: string): string => path.split('/').pop() ?? path;

export function parentOf(path: string): string {
  const i = path.lastIndexOf('/');
  return i < 0 ? '' : path.slice(0, i);
}

export function childPath(dir: string, name: string): string {
  return dir ? `${dir}/${name.trim()}` : name.trim();
}

/** `files.rename`'s `to`: the new path in the same folder (the full relative path, not only the name). */
export function renamedPath(from: string, name: string): string {
  return childPath(parentOf(from), name);
}

/** The path itself, or something inside it when it is a directory. */
export function isWithin(path: string, prefix: string): boolean {
  return path === prefix || path.startsWith(`${prefix}/`);
}

/** Where a path is after `from` was renamed to `to` (a file, or anything inside a renamed directory). */
export function movedPath(path: string, from: string, to: string): string {
  return isWithin(path, from) ? to + path.slice(from.length) : path;
}

// ---- tabs ------------------------------------------------------------------------------------------------------

export const MAX_TABS = 8;

export const tabKey = (file: FileRef): string => `${file.worktree ?? ''}:${file.path}`;

export interface Tabs {
  readonly files: readonly FileRef[];
  readonly active: string | null;
}

export const NO_TABS: Tabs = { files: [], active: null };

/** Opens a file: focused when already open; otherwise added after the active tab. With MAX_TABS open, the oldest
 * tab without unsaved changes goes (none: the oldest). */
export function openTab(tabs: Tabs, file: FileRef, dirty: (key: string) => boolean = () => false): Tabs {
  const key = tabKey(file);
  if (tabs.files.some((f) => tabKey(f) === key)) return { ...tabs, active: key };
  let files = [...tabs.files];
  if (files.length >= MAX_TABS) {
    const victim = files.find((f) => !dirty(tabKey(f)) && tabKey(f) !== tabs.active) ?? files[0];
    files = files.filter((f) => f !== victim);
  }
  const at = tabs.active ? files.findIndex((f) => tabKey(f) === tabs.active) + 1 : files.length;
  files.splice(at <= 0 ? files.length : at, 0, { worktree: file.worktree ?? null, path: file.path });
  return { files, active: key };
}

/** Closes a tab; the neighbour to the right (else left) becomes active when it was the active one. */
export function closeTab(tabs: Tabs, key: string): Tabs {
  const index = tabs.files.findIndex((f) => tabKey(f) === key);
  if (index < 0) return tabs;
  const files = tabs.files.filter((_, i) => i !== index);
  if (tabs.active !== key) return { files, active: tabs.active };
  const next = files[index] ?? files[index - 1] ?? null;
  return { files, active: next ? tabKey(next) : null };
}

/** After a rename in `worktree`: the tabs follow their files. */
export function renameInTabs(tabs: Tabs, worktree: string | null, from: string, to: string): Tabs {
  const move = (f: FileRef): FileRef => ((f.worktree ?? null) === worktree ? { worktree, path: movedPath(f.path, from, to) } : f);
  const files = tabs.files.map(move);
  const active = tabs.active ? tabKey(move(tabs.files.find((f) => tabKey(f) === tabs.active) ?? { worktree: null, path: '' })) : null;
  return { files, active: active && files.some((f) => tabKey(f) === active) ? active : (tabs.active ?? null) };
}

/** After a delete in `worktree`: the tabs of the deleted file (or of anything in the deleted directory) close. */
export function deleteInTabs(tabs: Tabs, worktree: string | null, path: string): Tabs {
  let next = tabs;
  for (const f of tabs.files) if ((f.worktree ?? null) === worktree && isWithin(f.path, path)) next = closeTab(next, tabKey(f));
  return next;
}
