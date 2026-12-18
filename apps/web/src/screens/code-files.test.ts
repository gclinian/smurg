// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { childPath, closeTab, deleteInTabs, MAX_TABS, movedPath, nameProblem, NO_TABS, openTab, renamedPath, renameInTabs, tabKey, type Tabs } from './code-files.ts';

const f = (path: string, worktree: string | null = null) => ({ worktree, path });

describe('the file tree’s paths', () => {
  it('checks a typed name', () => {
    expect(nameProblem('ok.ts')).toBeNull();
    expect(nameProblem('  ')).toBe('empty');
    expect(nameProblem('a/b')).toBe('separator');
    expect(nameProblem('a\\b')).toBe('separator');
    expect(nameProblem('..')).toBe('dots');
  });

  it('builds the paths the ops take', () => {
    expect(childPath('', 'a.ts')).toBe('a.ts');
    expect(childPath('src', ' a.ts ')).toBe('src/a.ts');
    expect(renamedPath('src/a.ts', 'b.ts')).toBe('src/b.ts');
    expect(renamedPath('a.ts', 'b.ts')).toBe('b.ts');
    expect(movedPath('src/util/a.ts', 'src/util', 'src/lib')).toBe('src/lib/a.ts');
    expect(movedPath('src/utility.ts', 'src/util', 'src/lib')).toBe('src/utility.ts');
  });
});

describe('the tabs', () => {
  it('opens, focuses an open one, and closes to a neighbour', () => {
    let tabs: Tabs = NO_TABS;
    tabs = openTab(tabs, f('a'));
    tabs = openTab(tabs, f('b'));
    tabs = openTab(tabs, f('c'));
    expect(tabs.files.map((x) => x.path)).toEqual(['a', 'b', 'c']);
    tabs = openTab(tabs, f('a'));
    expect(tabs.active).toBe(tabKey(f('a')));
    tabs = openTab(tabs, f('d'));
    expect(tabs.files.map((x) => x.path)).toEqual(['a', 'd', 'b', 'c']);
    tabs = closeTab(tabs, tabKey(f('d')));
    expect(tabs.active).toBe(tabKey(f('b')));
    tabs = closeTab(closeTab(closeTab(tabs, tabKey(f('c'))), tabKey(f('b'))), tabKey(f('a')));
    expect(tabs).toEqual(NO_TABS);
  });

  it('keeps the same path of two worktrees apart', () => {
    const tabs = openTab(openTab(NO_TABS, f('a')), f('a', 'feature'));
    expect(tabs.files).toHaveLength(2);
  });

  it('keeps at most a few, dropping the oldest without unsaved changes', () => {
    let tabs: Tabs = NO_TABS;
    for (let i = 0; i < MAX_TABS; i++) tabs = openTab(tabs, f(`f${i}`));
    tabs = openTab(tabs, f('new'), (key) => key === tabKey(f('f0')));
    expect(tabs.files).toHaveLength(MAX_TABS);
    expect(tabs.files.map((x) => x.path)).toContain('f0');
    expect(tabs.files.map((x) => x.path)).not.toContain('f1');
  });

  it('follows a rename and closes after a delete, in that worktree only', () => {
    let tabs = openTab(openTab(openTab(NO_TABS, f('src/a.ts')), f('src/b.ts', 'wt')), f('docs/x.md'));
    tabs = renameInTabs(tabs, null, 'src', 'lib');
    expect(tabs.files.map(tabKey)).toEqual([':lib/a.ts', 'wt:src/b.ts', ':docs/x.md']);
    tabs = deleteInTabs(tabs, null, 'docs');
    expect(tabs.files.map(tabKey)).toEqual([':lib/a.ts', 'wt:src/b.ts']);
    expect(tabs.active).toBe('wt:src/b.ts');
  });
});
