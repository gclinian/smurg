// Code mode for one machine: its worktrees, the file tree of the chosen one, and the file in the editor boundary.
import { useCallback, useEffect, useState } from 'react';
import { machinesOf, roleOn } from '../api/adapters.ts';
import type { FileEntry, FileRef, MachineId, WorktreeInfo } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { EditorPane } from '../editor/EditorPane.tsx';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { Icon } from '../ui/icons.tsx';
import { Badge, Button, Empty, IconButton, Select, TextInput, cx } from '../ui/kit.tsx';

export function CodeMode() {
  const { model, ui } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const chosen = useStore(ui, (s) => s.codeMachine);
  const machine = chosen ?? thisMachine;
  const machines = machinesOf(members).filter(({ machine: m }) => m.online);
  const [worktree, setWorktree] = useState<string | null>(null);
  const [file, setFile] = useState<FileRef | null>(null);
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    setWorktree(null);
    setFile(null);
  }, [machine]);

  useEffect(
    () =>
      model.onFiles((event) => {
        if (event.machine !== machine) return;
        if (file && (event.worktree ?? null) === (file.worktree ?? null) && event.paths.includes(file.path)) setRevision((r) => r + 1);
      }),
    [model, machine, file],
  );

  if (!machine) return <Empty icon="code" title={t('common.loading')} />;
  const role = roleOn(members, thisMachine, machine);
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
        <Worktrees machine={machine} canCreate={role === 'agent'} canRemove={machine === thisMachine} selected={worktree} onSelect={(name) => { setWorktree(name); setFile(null); }} />
        <FileTree key={`${machine}/${worktree ?? ''}`} machine={machine} worktree={worktree} selected={file} onOpen={setFile} />
      </aside>
      <div className="code-main">
        {file ? (
          <EditorPane machine={machine} file={file} writable={role !== 'viewer'} revision={revision} />
        ) : (
          <Empty icon="file" title={t('code.noFileTitle')}>
            <p>{t('code.noFileBody')}</p>
          </Empty>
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
      .catch((e: unknown) => notify(toTransportError(e).message, 'error'));
  };
  const remove = (w: WorktreeInfo): void => {
    const force = w.dirty;
    if (!window.confirm(force ? t('code.removeDirtyConfirm', { name: w.name }) : t('code.removeConfirm', { name: w.name }))) return;
    model.transport
      .request('worktree.remove', { ...model.machineParam(machine), name: w.name, force })
      .then(() => {
        if (selected === w.name) onSelect(null);
        load();
      })
      .catch((e: unknown) => notify(toTransportError(e).message, 'error'));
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
              {canRemove && !w.main && <IconButton icon="close" className="danger-hover" label={t('code.remove', { name: w.name })} onClick={() => remove(w)} />}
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

const basename = (path: string): string => path.split('/').pop() ?? path;

function FileTree({ machine, worktree, selected, onOpen }: { machine: MachineId; worktree: string | null; selected: FileRef | null; onOpen: (file: FileRef) => void }) {
  const t = useT();
  return (
    <section className="files" aria-labelledby="files-title">
      <h3 id="files-title" className="side-title">
        {t('code.files')}
      </h3>
      <ul className="file-tree" role="tree" aria-labelledby="files-title">
        <DirChildren machine={machine} worktree={worktree} dir="" depth={0} selected={selected} onOpen={onOpen} />
      </ul>
    </section>
  );
}

function DirChildren({ machine, worktree, dir, depth, selected, onOpen }: { machine: MachineId; worktree: string | null; dir: string; depth: number; selected: FileRef | null; onOpen: (file: FileRef) => void }) {
  const { model } = useApp();
  const t = useT();
  const [entries, setEntries] = useState<readonly FileEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const load = useCallback(() => {
    model.transport
      .request('files.list', { ...model.machineParam(machine), dir: { worktree, path: dir } })
      .then((r) => setEntries(sortEntries(r.entries)))
      .catch((e: unknown) => setError(toTransportError(e).message));
  }, [model, machine, worktree, dir]);
  useEffect(load, [load]);
  useEffect(
    () =>
      model.onFiles((event) => {
        if (event.machine !== machine || (event.worktree ?? null) !== worktree) return;
        if (event.paths.some((p) => parentOf(p) === dir)) load();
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
        const expanded = open.has(entry.path);
        const isSelected = selected?.path === entry.path;
        return (
          <li key={entry.path} role="treeitem" aria-expanded={isDir ? expanded : undefined} aria-selected={isSelected}>
            <button
              type="button"
              className={cx('file-row', isSelected && 'file-on')}
              style={{ paddingInlineStart: `${8 + depth * 14}px` }}
              onClick={() => {
                if (!isDir) {
                  onOpen({ worktree, path: entry.path });
                  return;
                }
                const next = new Set(open);
                if (expanded) next.delete(entry.path);
                else next.add(entry.path);
                setOpen(next);
              }}
            >
              <Icon name={isDir ? (expanded ? 'chevronDown' : 'chevronRight') : 'file'} size={13} />
              <span>{basename(entry.path)}</span>
            </button>
            {isDir && expanded && (
              <ul role="group">
                <DirChildren machine={machine} worktree={worktree} dir={entry.path} depth={depth + 1} selected={selected} onOpen={onOpen} />
              </ul>
            )}
          </li>
        );
      })}
    </>
  );
}

function parentOf(path: string): string {
  const i = path.lastIndexOf('/');
  return i < 0 ? '' : path.slice(0, i);
}

/** Directories first, then by name. */
export function sortEntries(entries: readonly FileEntry[]): FileEntry[] {
  return [...entries].sort((a, b) => (a.kind === b.kind ? a.path.localeCompare(b.path) : a.kind === 'dir' ? -1 : 1));
}
