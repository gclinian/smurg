// The editor boundary of code mode. A text file opens in the shared editor (SharedEditor: Monaco with y-monaco over
// `doc.*`, DESIGN.md section 10), which is loaded lazily with its Yjs and Monaco chunks; a binary or too large file
// gets a plain message and no editor. The first check reads the file once (`files.read`), so neither chunk is
// loaded for a file that cannot be edited.
import { lazy, Suspense, useEffect, useState } from 'react';
import { fromBase64 } from '../api/base64.ts';
import type { FileRef, MachineId } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { formatBytes } from '../ui/format.ts';
import { Empty } from '../ui/kit.tsx';

const SharedEditor = lazy(() => import('./SharedEditor.tsx'));

export interface EditorProps {
  readonly machine: MachineId;
  readonly file: FileRef;
  /** The caller may edit (this machine, or the `editor` role there). */
  readonly writable: boolean;
  /** Bumped when a `files` event names this file (a binary or large file is checked again). */
  readonly revision: number;
  /** Unsaved changes (the tab's dirty mark). */
  readonly onDirty?: (dirty: boolean) => void;
}

/** Larger files are not opened in the shared editor. */
export const EDITOR_MAX_BYTES = 1024 * 1024;

type Check = { kind: 'text' } | { kind: 'binary'; size: number } | { kind: 'large'; size: number };

/** Text when it decodes as UTF-8 without NUL bytes; binary otherwise. */
export function classify(bytes: Uint8Array): { kind: 'text'; text: string } | { kind: 'binary' } {
  if (bytes.includes(0)) return { kind: 'binary' };
  try {
    return { kind: 'text', text: new TextDecoder('utf-8', { fatal: true }).decode(bytes) };
  } catch {
    return { kind: 'binary' };
  }
}

export function EditorPane({ machine, file, writable, revision, onDirty }: EditorProps) {
  const { model } = useApp();
  const t = useT();
  const [check, setCheck] = useState<Check | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A text file stays in the editor across `files` events (the document follows the file itself).
  const recheck = check?.kind === 'text' ? 0 : revision;

  useEffect(() => {
    let live = true;
    setError(null);
    model.transport
      .request('files.read', { ...model.machineParam(machine), file })
      .then((result) => {
        if (!live) return;
        const bytes = fromBase64(result.data);
        if (bytes.length > EDITOR_MAX_BYTES) setCheck({ kind: 'large', size: bytes.length });
        else setCheck(classify(bytes).kind === 'text' ? { kind: 'text' } : { kind: 'binary', size: bytes.length });
      })
      .catch((e: unknown) => live && setError(toTransportError(e).message));
    return () => {
      live = false;
    };
  }, [model, machine, file.path, file.worktree, recheck]);

  useEffect(() => {
    if (check && check.kind !== 'text') onDirty?.(false);
  }, [check, onDirty]);

  if (error) return <p className="panel-error">{t('code.readFailed', { message: error })}</p>;
  if (!check) return <p className="panel-note">{t('common.loading')}</p>;
  if (check.kind !== 'text') {
    return (
      <div className="editor">
        <header className="editor-head">
          <span className="mono editor-path">{file.path}</span>
          <span className="muted">{formatBytes(check.size)}</span>
        </header>
        <Empty icon="file" title={check.kind === 'binary' ? t('code.binary') : t('code.tooLarge')}>
          <p>{t('code.notShown')}</p>
        </Empty>
      </div>
    );
  }
  return (
    <Suspense fallback={<p className="panel-note">{t('editor.loading')}</p>}>
      <SharedEditor machine={machine} file={file} writable={writable} {...(onDirty ? { onDirty } : {})} />
    </Suspense>
  );
}
