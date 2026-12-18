// Code mode for one machine: its worktrees, the file tree of the chosen one (with the actions the grant allows),
// and the open files in tabs, each in the shared editor (editor/EditorPane.tsx).
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { findMachine, machinesOf, roleOn } from '../api/adapters.ts';
import type { FileEntry, FileRef, MachineId, WorktreeInfo } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp, useWeb } from '../app/context.tsx';
import { matchShortcut, shortcutText } from '../app/shortcuts.ts';
import { EditorPane } from '../editor/EditorPane.tsx';
import { canWriteFiles } from '../editor/rights.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { createStore, useStore, type Store } from '../state/store.ts';
import { Icon } from '../ui/icons.tsx';
import { confirmAction } from '../ui/confirm.tsx';
import { Badge, Button, Dialog, Empty, Field, IconButton, Select, TextInput, cx } from '../ui/kit.tsx';
import {
  basename,
  childPath,
  closeTab,
  deleteInTabs,
  nameProblem,
  NO_TABS,
  openTab,
  parentOf,
  renamedPath,
  renameInTabs,
  tabKey,
  type Tabs,
} from './code-files.ts';

/** The worktree and the open files of code mode: kept while the person looks at terminals or settings, so the files
 * are open again (and catch up) when they come back. Reset when another machine is chosen. */
interface CodeState {
  readonly machine: MachineId | null;
  readonly worktree: string | null;
  readonly tabs: Tabs;
}
const codeStates = new WeakMap<object, Store<CodeState>>();
function codeStateOf(model: object): Store<CodeState> {
  let store = codeStates.get(model);
  if (!store) codeStates.set(model, (store = createStore<CodeState>({ machine: null, worktree: null, tabs: NO_TABS })));
  return store;
}

export function CodeMode() {
  const { model, ui } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const chosen = useStore(ui, (s) => s.codeMachine);
  const { browser } = useWeb();
  // A browser has no files of its own: the first computer that is there.
  const first = browser ? (machinesOf(members).find(({ machine: m }) => m.online)?.machine.machine_id ?? null) : thisMachine;
  const machine = chosen ?? first;
  const machines = machinesOf(members).filter(({ machine: m }) => m.online || m.machine_id === machine);
  const codeState = codeStateOf(model);
  const kept = useStore(codeState);
  const current = kept.machine === machine ? kept : { machine, worktree: null, tabs: NO_TABS };
  const worktree = current.worktree;
  const tabs = current.tabs;
  const setWorktree = useCallback((next: string | null) => codeState.set((s) => ({ ...(s.machine === machine ? s : { tabs: NO_TABS }), machine, worktree: next })), [codeState, machine]);
  const setTabs = useCallback(
    (change: (s: Tabs) => Tabs) => codeState.set((s) => (s.machine === machine ? { ...s, tabs: change(s.tabs) } : { machine, worktree: null, tabs: change(NO_TABS) })),
    [codeState, machine],
  );
  const [dirty, setDirty] = useState<Readonly<Record<string, boolean>>>({});
  const [revisions, setRevisions] = useState<Readonly<Record<string, number>>>({});
  const dirtyRef = useRef(dirty);
  dirtyRef.current = dirty;

  useEffect(() => {
    setDirty({});
  }, [machine]);

  useEffect(
    () =>
      model.onFiles((event) => {
        if (event.machine !== machine) return;
        const keys = event.paths.map((path) => tabKey({ worktree: event.worktree ?? null, path }));
        setRevisions((all) => {
          const next = { ...all };
          for (const key of keys) next[key] = (next[key] ?? 0) + 1;
          return next;
        });
      }),
    [model, machine],
  );

  const open = useCallback((file: FileRef) => setTabs((s) => openTab(s, file, (key) => dirtyRef.current[key] === true)), [setTabs]);
  const close = useCallback((key: string) => setTabs((s) => closeTab(s, key)), [setTabs]);
  const markDirty = useCallback((key: string, value: boolean) => setDirty((all) => (all[key] === value ? all : { ...all, [key]: value })), []);

  // Ctrl+Shift+W (the app's "close" shortcut) closes the open file here, before the app would close a terminal pane.
  const activeRef = useRef(tabs.active);
  activeRef.current = tabs.active;
  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (matchShortcut(event) !== 'closePane' || !activeRef.current) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      close(activeRef.current);
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [close]);

  if (!machine) return <Empty icon="code" title={t('common.loading')} />;
  const role = roleOn(members, thisMachine, machine);
  const isThisMachine = machine === thisMachine;
  const canWrite = canWriteFiles(role, isThisMachine);
  const online = isThisMachine || (findMachine(members, machine)?.machine.online ?? false);
  const activeFile = tabs.files.find((f) => tabKey(f) === tabs.active) ?? null;
  return (
    <div className="code">
      <aside className="code-side" aria-label={t('code.sideLabel')}>
        <Select aria-label={t('code.machine')} value={machine} onChange={(e) => ui.set((s) => ({ ...s, codeMachine: e.target.value }))}>
          {machines.map(({ machine: m, member }) => (
            <option key={m.machine_id} value={m.machine_id}>
              {m.this_machine ? t('session.machineThis', { machine: m.name }) : t('session.machineOf', { machine: m.name, member: member.name })}
            </option>
          ))}
        </Select>
        <Worktrees machine={machine} canCreate={role === 'agent'} canRemove={isThisMachine} selected={worktree} onSelect={setWorktree} />
        <FileTree
          key={`${machine}/${worktree ?? ''}`}
          machine={machine}
          worktree={worktree}
          canWrite={canWrite && online}
          selected={activeFile}
          onOpen={open}
          onRenamed={(from, to) => setTabs((s) => renameInTabs(s, worktree, from, to))}
          onDeleted={(path) => setTabs((s) => deleteInTabs(s, worktree, path))}
        />
      </aside>
      <div className="code-main">
        {tabs.files.length === 0 ? (
          <Empty icon="file" title={t('code.noFileTitle')}>
            <p>{t('code.noFileBody')}</p>
          </Empty>
        ) : (
          <div className="code-editors">
            <div className="code-tabs" role="tablist" aria-label={t('editor.tabs')}>
              {tabs.files.map((f) => {
                const key = tabKey(f);
                const on = key === tabs.active;
                return (
                  <div key={key} className={cx('code-tab', on && 'code-tab-on')}>
                    <button type="button" role="tab" aria-selected={on} className="code-tab-name" title={f.worktree ? `${f.worktree}: ${f.path}` : f.path} onClick={() => setTabs((s) => ({ ...s, active: key }))}>
                      <span>{basename(f.path)}</span>
                      {dirty[key] && (
                        <span className="code-tab-dirty" role="img" aria-label={t('editor.unsaved')} title={t('editor.unsaved')}>
                          ●
                        </span>
                      )}
                    </button>
                    <IconButton icon="close" className="code-tab-close" label={t('editor.closeTab', { name: basename(f.path), keys: shortcutText('KeyW') })} onClick={() => close(key)} />
                  </div>
                );
              })}
            </div>
            {tabs.files.map((f) => {
              const key = tabKey(f);
              return (
                <div key={key} className="code-editor-slot" role="tabpanel" hidden={key !== tabs.active}>
                  <EditorPane machine={machine} file={f} writable={canWrite} revision={revisions[key] ?? 0} onDirty={(d) => markDirty(key, d)} />
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}

function Worktrees({ machine, canCreate, canRemove, selected, onSelect }: { machine: MachineId; canCreate: boolean; canRemove: boolean; selected: string | null; onSelect: (name: string | null) => void }) {
  const { model } = useApp();
  const t = useT();
  const [list, setList] = useState<readonly WorktreeInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [name, setName] = useState('');
  const load = useCallback(() => {
    model.transport
      .request('worktree.list', { ...model.machineParam(machine) })
      .then((r) => {
        setList(r.worktrees);
        setError(null);
      })
      .catch((e: unknown) => setError(toTransportError(e).message));
  }, [model, machine]);
  useEffect(load, [load]);

  const create = (): void => {
    model.transport
      .request('worktree.create', { ...model.machineParam(machine), name })
      .then((r) => {
        setName('');
        load();
        onSelect(r.worktree.name);
      })
      .catch((e: unknown) => notify(explainError(e), 'error'));
  };
  const remove = async (w: WorktreeInfo): Promise<void> => {
    const force = w.dirty;
    const yes = await confirmAction({
      title: force ? t('code.removeDirtyConfirm', { name: w.name }) : t('code.removeConfirm', { name: w.name }),
      body: force ? t('code.removeDirtyConfirmBody') : t('code.removeConfirmBody'),
      confirm: t('code.removeButton'),
      danger: true,
    });
    if (!yes) return;
    model.transport
      .request('worktree.remove', { ...model.machineParam(machine), name: w.name, force })
      .then(() => {
        if (selected === w.name) onSelect(null);
        load();
      })
      .catch((e: unknown) => notify(explainError(e), 'error'));
  };

  return (
    <section className="worktrees" aria-labelledby="worktrees-title">
      <h3 id="worktrees-title" className="side-title">
        {t('code.worktrees')}
      </h3>
      {error && <p className="panel-error">{error}</p>}
      <ul className="worktree-list">
        {(list ?? []).map((w) => {
          const value = w.main ? null : w.name;
          return (
            <li key={w.name} className={cx('worktree', selected === value && 'worktree-on')}>
              <button type="button" className="worktree-row" aria-current={selected === value ? 'true' : undefined} onClick={() => onSelect(value)}>
                <Icon name={w.main ? 'folder' : 'branch'} size={14} />
                <span className="worktree-name">{w.name}</span>
                {w.branch && <span className="muted mono">{w.branch}</span>}
                {w.dirty && <Badge tone="warn">{t('code.dirty')}</Badge>}
              </button>
              {canRemove && !w.main && <IconButton icon="close" className="danger-hover" label={t('code.remove', { name: w.name })} onClick={() => void remove(w)} />}
            </li>
          );
        })}
      </ul>
      {canCreate && (
        <form
          className="worktree-new"
          onSubmit={(e) => {
            e.preventDefault();
            if (name) create();
          }}
        >
          <TextInput aria-label={t('code.newWorktree')} placeholder={t('code.newWorktree')} value={name} onChange={(e) => setName(e.target.value)} />
          <Button size="sm" type="submit" icon="plus" disabled={!name}>
            {t('code.create')}
          </Button>
        </form>
      )}
    </section>
  );
}

type Ask = { kind: 'file' | 'dir'; dir: string } | { kind: 'rename'; entry: FileEntry };

interface TreeProps {
  readonly machine: MachineId;
  readonly worktree: string | null;
  readonly canWrite: boolean;
  readonly selected: FileRef | null;
  readonly onOpen: (file: FileRef) => void;
  readonly onRenamed: (from: string, to: string) => void;
  readonly onDeleted: (path: string) => void;
}

function FileTree({ machine, worktree, canWrite, selected, onOpen, onRenamed, onDeleted }: TreeProps) {
  const { model } = useApp();
  const t = useT();
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  /** The directory new files and folders go into: the last one clicked, or the folder of the last file. */
  const [here, setHere] = useState('');
  const [reload, setReload] = useState(0);
  const [ask, setAsk] = useState<Ask | null>(null);

  const toggle = (dir: string): void => {
    setHere(dir);
    setExpanded((s) => {
      const next = new Set(s);
      if (next.has(dir)) next.delete(dir);
      else next.add(dir);
      return next;
    });
  };

  const run = (action: Promise<unknown>, after: () => void): void => {
    action.then(
      () => {
        after();
        setReload((n) => n + 1);
      },
      (e: unknown) => notify(explainError(e), 'error'),
    );
  };

  const submit = (name: string): void => {
    if (!ask) return;
    const target = { ...model.machineParam(machine) };
    if (ask.kind === 'rename') {
      const from = ask.entry.path;
      const to = renamedPath(from, name);
      if (to === from) return setAsk(null);
      run(model.transport.request('files.rename', { ...target, from: { worktree, path: from }, to }), () => {
        setAsk(null);
        onRenamed(from, to);
      });
    } else {
      const path = childPath(ask.dir, name);
      const dir = ask.kind === 'dir';
      run(model.transport.request('files.create', { ...target, file: { worktree, path }, dir }), () => {
        setAsk(null);
        if (ask.dir) setExpanded((s) => new Set(s).add(ask.dir));
        if (dir) setExpanded((s) => new Set(s).add(path));
        else onOpen({ worktree, path });
      });
    }
  };

  const remove = async (entry: FileEntry): Promise<void> => {
    const name = basename(entry.path);
    const yes = await confirmAction({
      title: entry.kind === 'dir' ? t('files.deleteDirConfirm', { name }) : t('files.deleteConfirm', { name }),
      body: t('files.deleteConfirmBody'),
      confirm: t('files.deleteButton'),
      danger: true,
    });
    if (!yes) return;
    run(model.transport.request('files.delete', { ...model.machineParam(machine), file: { worktree, path: entry.path } }), () => onDeleted(entry.path));
  };

  return (
    <section className="files" aria-labelledby="files-title">
      <div className="files-head">
        <h3 id="files-title" className="side-title">
          {t('code.files')}
        </h3>
        {canWrite && (
          <>
            <IconButton icon="filePlus" label={t('files.newFile')} onClick={() => setAsk({ kind: 'file', dir: here })} />
            <IconButton icon="folderPlus" label={t('files.newFolder')} onClick={() => setAsk({ kind: 'dir', dir: here })} />
          </>
        )}
        <IconButton icon="refresh" label={t('files.refresh')} onClick={() => setReload((n) => n + 1)} />
      </div>
      <ul className="file-tree" role="tree" aria-labelledby="files-title">
        <DirChildren
          machine={machine}
          worktree={worktree}
          dir=""
          depth={0}
          reload={reload}
          expanded={expanded}
          selected={selected}
          canWrite={canWrite}
          onToggle={toggle}
          onOpen={(file) => {
            setHere(parentOf(file.path));
            onOpen(file);
          }}
          onRename={(entry) => setAsk({ kind: 'rename', entry })}
          onDelete={(entry) => void remove(entry)}
        />
      </ul>
      {ask && <NameDialog ask={ask} onClose={() => setAsk(null)} onSubmit={submit} />}
    </section>
  );
}

function NameDialog({ ask, onClose, onSubmit }: { ask: Ask; onClose: () => void; onSubmit: (name: string) => void }) {
  const t = useT();
  const [name, setName] = useState(ask.kind === 'rename' ? basename(ask.entry.path) : '');
  const [touched, setTouched] = useState(false);
  const problem = nameProblem(name);
  const where = ask.kind === 'rename' ? parentOf(ask.entry.path) : ask.dir;
  const folder = where || t('files.topFolder');
  const title =
    ask.kind === 'rename' ? t('files.renameTitle', { name: basename(ask.entry.path) }) : ask.kind === 'dir' ? t('files.newFolderTitle', { folder }) : t('files.newFileTitle', { folder });
  const error = touched && problem ? (problem === 'empty' ? t('files.nameEmpty') : problem === 'separator' ? t('files.nameSeparator') : t('files.nameDots')) : null;
  const send = (event?: FormEvent): void => {
    event?.preventDefault();
    setTouched(true);
    if (!problem) onSubmit(name.trim());
  };
  return (
    <Dialog
      open
      title={title}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" onClick={() => send()}>
            {ask.kind === 'rename' ? t('files.renameButton') : t('code.create')}
          </Button>
        </>
      }
    >
      <form onSubmit={send}>
        <Field label={t('files.name')} error={error}>
          {(id, describedBy) => <TextInput id={id} aria-describedby={describedBy} aria-invalid={error ? true : undefined} value={name} autoFocus onChange={(e) => setName(e.target.value)} />}
        </Field>
      </form>
    </Dialog>
  );
}

interface DirProps {
  readonly machine: MachineId;
  readonly worktree: string | null;
  readonly dir: string;
  readonly depth: number;
  readonly reload: number;
  readonly expanded: ReadonlySet<string>;
  readonly selected: FileRef | null;
  readonly canWrite: boolean;
  readonly onToggle: (dir: string) => void;
  readonly onOpen: (file: FileRef) => void;
  readonly onRename: (entry: FileEntry) => void;
  readonly onDelete: (entry: FileEntry) => void;
}

function DirChildren(props: DirProps) {
  const { machine, worktree, dir, depth, reload, expanded, selected, canWrite, onToggle, onOpen, onRename, onDelete } = props;
  const { model } = useApp();
  const t = useT();
  const [entries, setEntries] = useState<readonly FileEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    model.transport
      .request('files.list', { ...model.machineParam(machine), dir: { worktree, path: dir } })
      .then((r) => {
        setEntries(sortEntries(r.entries));
        setError(null);
      })
      .catch((e: unknown) => setError(toTransportError(e).message));
  }, [model, machine, worktree, dir]);
  useEffect(load, [load, reload]);
  useEffect(
    () =>
      model.onFiles((event) => {
        if (event.machine !== machine || (event.worktree ?? null) !== worktree) return;
        if (event.paths.some((p) => parentOf(p) === dir || p === dir)) load();
      }),
    [model, machine, worktree, dir, load],
  );
  if (error) return <li className="tree-note">{error}</li>;
  if (!entries) return <li className="tree-note">{t('common.loading')}</li>;
  if (entries.length === 0 && depth === 0) return <li className="tree-note">{t('code.noFiles')}</li>;
  return (
    <>
      {entries.map((entry) => {
        const isDir = entry.kind === 'dir';
        const open = expanded.has(entry.path);
        const isSelected = !isDir && selected?.path === entry.path && (selected.worktree ?? null) === worktree;
        const name = basename(entry.path);
        return (
          <li key={entry.path} role="treeitem" aria-expanded={isDir ? open : undefined} aria-selected={isSelected}>
            <div className="file-line">
              <button
                type="button"
                className={cx('file-row', isSelected && 'file-on')}
                style={{ paddingInlineStart: `${8 + depth * 14}px` }}
                onClick={() => (isDir ? onToggle(entry.path) : onOpen({ worktree, path: entry.path }))}
              >
                <Icon name={isDir ? (open ? 'chevronDown' : 'chevronRight') : 'file'} size={13} />
                <span>{name}</span>
              </button>
              {canWrite && (
                <span className="file-actions">
                  <IconButton icon="pencil" label={t('files.rename', { name })} onClick={() => onRename(entry)} />
                  <IconButton icon="trash" className="danger-hover" label={t('files.delete', { name })} onClick={() => onDelete(entry)} />
                </span>
              )}
            </div>
            {isDir && open && (
              <ul role="group">
                <DirChildren {...props} dir={entry.path} depth={depth + 1} />
              </ul>
            )}
          </li>
        );
      })}
    </>
  );
}

/** Directories first, then by name. */
export function sortEntries(entries: readonly FileEntry[]): FileEntry[] {
  return [...entries].sort((a, b) => (a.kind === b.kind ? a.path.localeCompare(b.path) : a.kind === 'dir' ? -1 : 1));
}
