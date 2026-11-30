// The shared editor of one text file (DESIGN.md section 10): a DocProvider over `doc.*` and the editor widget
// (Monaco, loaded on first use) bound to its Y.Text. Lazily loaded by EditorPane, so neither Yjs nor Monaco is in
// the app's first chunk. It shows who else is in the file, saving / saved, why it is read-only when it is, and the
// notices of the document (closed by its machine, changed on disk, a conflict).
import { useEffect, useMemo, useRef, useState } from 'react';
import { findMachine, roleOn } from '../api/adapters.ts';
import { refusalKey } from '../api/refusals.ts';
import type { FileRef, MachineId } from '../api/generated/index.ts';
import { useApp } from '../app/context.tsx';
import { isAppShortcut } from '../app/shortcuts.ts';
import { useT } from '../i18n/i18n.ts';
import { useTheme } from '../state/prefs.ts';
import { createStore, useStore } from '../state/store.ts';
import { Badge, Button } from '../ui/kit.tsx';
import { DocProvider, type DocStatus } from './doc-provider.ts';
import { loadEngine, type EditorHandle } from './engine.ts';
import { languageFor } from './language.ts';
import { cursorCss, remoteCursors, type RemoteCursor } from './presence.ts';
import { canWriteFiles, editorAccess, type ReadOnlyReason } from './rights.ts';

export interface SharedEditorProps {
  readonly machine: MachineId;
  readonly file: FileRef;
  /** The caller's own role check (CodeMode); the machine's `writable` and the connection are added here. */
  readonly writable: boolean;
  /** Unsaved changes (the tab's dirty mark). */
  readonly onDirty?: (dirty: boolean) => void;
}

const IDLE = createStore<DocStatus>({ phase: 'opening', writable: null, save: 'saved', unsent: false, notice: null, error: null, resyncs: 0, generation: 0 });

export default function SharedEditor({ machine, file, writable, onDirty }: SharedEditorProps) {
  const { model } = useApp();
  const t = useT();
  const theme = useTheme();
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  const account = useStore(model.status, (s) => s?.account ?? null);
  const connected = useStore(model.connection, (c) => c.state === 'connected');
  const found = findMachine(members, machine);
  const isThisMachine = machine === thisMachine;
  const machineOnline = isThisMachine || (found?.machine.online ?? false);
  const owner = found?.member.name ?? '';
  const role = roleOn(members, thisMachine, machine);
  const roleAllows = writable && canWriteFiles(role, isThisMachine);

  const [provider, setProvider] = useState<DocProvider | null>(null);
  const start = useRef({ isThisMachine, account, roleAllows });
  start.current = { isThisMachine, account, roleAllows };
  useEffect(() => {
    const { isThisMachine: local, account: me, roleAllows: allowed } = start.current;
    const p = new DocProvider({
      transport: model.transport,
      workspace: model.workspaceId.get(),
      machine,
      local,
      file: { worktree: file.worktree ?? null, path: file.path },
      user: { id: me?.user_id ?? 'me', name: me?.name ?? 'me' },
    });
    p.setEditable(allowed);
    setProvider(p);
    return () => {
      p.destroy();
      setProvider(null);
    };
  }, [model, machine, file.worktree, file.path]);

  useEffect(() => provider?.setEditable(roleAllows), [provider, roleAllows]);
  useEffect(() => provider?.setMachineOnline(machineOnline), [provider, machineOnline]);

  const status = useStore(provider?.status ?? IDLE);
  // A fresh document (the machine loaded the file again): the editor and the cursors bind to the new one.
  const generation = status.generation;
  const access = editorAccess({ role: writable ? role : 'viewer', isThisMachine: isThisMachine && writable, daemonWritable: status.writable, online: machineOnline && connected, phase: status.phase });
  const reason: ReadOnlyReason | null = access.canEdit ? null : access.reason;
  const offlineWhy = !connected ? t('editor.disconnected') : t('editor.offline');
  // The role would allow writing, but the machine said no: tool configuration (`.claude`, `CLAUDE.md`, …), which
  // only the owner or a member with the agent role may change.
  const protectedFile = reason === 'viewer' && roleAllows && !isThisMachine && status.writable === false;
  const readOnlyText =
    reason === 'viewer'
      ? protectedFile
        ? t('editor.toolConfig')
        : t('editor.viewer', { owner: owner || t('editor.theOwner') })
      : reason === 'offline'
        ? status.error?.code === 'unavailable' && machineOnline && connected
          ? t('editor.busy')
          : offlineWhy
        : reason === 'reopening'
          ? t('editor.reopening')
          : reason === 'closed'
            ? t('editor.closed')
            : null;
  const failure = status.error ? (status.error.code === 'forbidden' ? (refusalKey('forbidden', status.error.message) === 'refusal.toolConfig' ? t('editor.toolConfig') : t('editor.notShared')) : status.error.code === 'too_large' ? t('editor.tooMany') : t('editor.openFailed', { message: status.error.message })) : null;

  const dirty = status.unsent || status.save === 'saving';
  useEffect(() => onDirty?.(dirty), [onDirty, dirty]);

  // Other people in the file, and the CSS of their cursors.
  const [cursors, setCursors] = useState<readonly RemoteCursor[]>([]);
  useEffect(() => {
    if (!provider) return;
    const update = (): void => setCursors(remoteCursors(provider.awareness.getStates(), provider.doc.clientID));
    update();
    const awareness = provider.awareness;
    awareness.on('change', update);
    return () => awareness.off('change', update);
  }, [provider, generation]);
  const css = useMemo(() => cursorCss(cursors), [cursors]);

  // The editor widget.
  const container = useRef<HTMLDivElement>(null);
  const handle = useRef<EditorHandle | null>(null);
  const [engine, setEngine] = useState<'loading' | 'ready' | 'failed'>('loading');
  const [attempt, setAttempt] = useState(0);
  /** Bumped for every widget made, so its read-only state and theme are set again. */
  const [bound, setBound] = useState(0);
  const settings = useRef({ theme, ariaLabel: t('editor.ariaLabel', { path: file.path }) });
  settings.current = { theme, ariaLabel: t('editor.ariaLabel', { path: file.path }) };
  useEffect(() => {
    const node = container.current;
    if (!provider || !node) return;
    let live = true;
    let created: EditorHandle | null = null;
    setEngine('loading');
    loadEngine().then(
      (e) => {
        if (!live) return;
        created = e.create(node, { text: provider.text, awareness: provider.awareness, path: file.path, language: languageFor(file.path), ...settings.current });
        handle.current = created;
        setEngine('ready');
        setBound((n) => n + 1);
      },
      () => live && setEngine('failed'),
    );
    return () => {
      live = false;
      created?.dispose();
      handle.current = null;
    };
  }, [provider, file.path, attempt, generation]);
  useEffect(() => handle.current?.setReadOnly(!access.canEdit, readOnlyText), [bound, access.canEdit, readOnlyText]);
  useEffect(() => handle.current?.setTheme(theme), [bound, theme]);

  // The app's own shortcuts (Ctrl+Shift+…) also work while the editor has focus: Monaco would take some of them.
  useEffect(() => {
    const node = container.current;
    if (!node) return;
    const onKey = (event: KeyboardEvent): void => {
      if (!isAppShortcut(event)) return;
      event.preventDefault();
      event.stopPropagation();
      const { code, key, ctrlKey, shiftKey, metaKey, altKey } = event;
      window.dispatchEvent(new KeyboardEvent('keydown', { code, key, ctrlKey, shiftKey, metaKey, altKey, bubbles: true, cancelable: true }));
    };
    node.addEventListener('keydown', onKey, true);
    return () => node.removeEventListener('keydown', onKey, true);
  }, []);

  const notice = status.notice;
  return (
    <div className="editor">
      <style>{css}</style>
      <header className="editor-head">
        <span className="mono editor-path">{file.path}</span>
        {!access.canEdit && <Badge tone={reason === 'offline' || reason === 'closed' || reason === 'reopening' ? 'warn' : 'neutral'}>{t('editor.readOnly')}</Badge>}
        <span className="editor-save" role="status" aria-live="polite">
          {status.phase === 'opening' ? t('editor.opening') : status.phase === 'resyncing' || status.phase === 'reopening' ? t('editor.catchingUp') : access.canEdit || dirty ? (dirty ? t('common.saving') : t('editor.saved')) : ''}
        </span>
        <span className="editor-people" aria-label={t('editor.people')}>
          {cursors.map((c) => (
            <span key={c.clientId} className="editor-person" style={{ borderColor: c.color }} title={c.name}>
              <span className="editor-person-dot" style={{ background: c.color }} aria-hidden="true" />
              {c.name}
            </span>
          ))}
        </span>
      </header>
      {readOnlyText && (
        <p className={reason === 'viewer' ? 'editor-note' : 'editor-note editor-note-warn'} role="note">
          {readOnlyText}
        </p>
      )}
      {status.phase === 'failed' && failure && (
        <p className="editor-note editor-note-warn" role="alert">
          {failure}{' '}
          <Button size="sm" variant="ghost" onClick={() => void provider?.resync()}>
            {t('common.retry')}
          </Button>
        </p>
      )}
      {notice && notice.kind !== 'closed' && (
        <p className="editor-note editor-note-warn" role="alert">
          {notice.kind === 'conflict'
            ? notice.message
              ? t('editor.conflictFrom', { message: notice.message })
              : t('editor.conflict')
            : notice.kind === 'save_failed'
              ? t('editor.saveFailed', { message: notice.message ?? '' })
              : notice.kind === 'unsent_lost'
                ? t('editor.unsentLost')
                : t('editor.changedOnDisk')}{' '}
          <Button size="sm" variant="ghost" onClick={() => provider?.dismissNotice()}>
            {t('common.dismiss')}
          </Button>
        </p>
      )}
      {engine === 'failed' && (
        <p className="editor-note editor-note-warn" role="alert">
          {t('editor.loadFailed')}{' '}
          <Button size="sm" variant="ghost" onClick={() => setAttempt((n) => n + 1)}>
            {t('common.retry')}
          </Button>
        </p>
      )}
      <div className="editor-body" data-engine={engine}>
        <div className="editor-mount" ref={container} />
        {engine === 'loading' && <p className="editor-loading">{t('editor.loading')}</p>}
      </div>
    </div>
  );
}
