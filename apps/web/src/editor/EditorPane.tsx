// The editor boundary of code mode. A text file opens in the shared editor (SharedEditor: Monaco with y-monaco over
// `doc.*`, DESIGN.md section 10), which is loaded lazily with its Yjs and Monaco chunks; a binary or too large file
// gets a plain message and no editor. The first check reads the file once (`files.read`, whose `binary` is the
// machine's verdict), so neither chunk is loaded for a file that cannot be edited. A protected path (`forbidden`)
// says the file is not shared.
import { lazy, Suspense, useEffect, useState } from 'react';
import { fromBase64 } from '../api/base64.ts';
import type { FileRef, MachineId } from '../api/generated/index.ts';
import { refusalKey } from '../api/refusals.ts';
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

/** What the editor does with a file: the machine's `binary` verdict (a NUL byte in the first 8000 bytes, or not
 * UTF-8: the shared editor would not open it), then the size. */
export function classifyRead(result: { binary?: boolean }, size: number): Check {
  if (result.binary) return { kind: 'binary', size };
  if (size > EDITOR_MAX_BYTES) return { kind: 'large', size };
  return { kind: 'text' };
}

export function EditorPane({ machine, file, writable, revision, onDirty }: EditorProps) {
  const { model } = useApp();
  const t = useT();
  const [check, setCheck] = useState<Check | null>(null);
  const [error, setError] = useState<{ code: string; message: string } | null>(null);
  // A text file stays in the editor across `files` events (the document follows the file itself).
  const recheck = check?.kind === 'text' ? 0 : revision;

  useEffect(() => {
    let live = true;
    setError(null);
    model.transport
      .request('files.read', { ...model.machineParam(machine), file })
      .then((result) => {
        if (!live) return;
        setCheck(classifyRead(result, fromBase64(result.data).length));
      })
      .catch((e: unknown) => {
        if (!live) return;
        const { code, message } = toTransportError(e);
        setError({ code, message });
      });
    return () => {
      live = false;
    };
  }, [model, machine, file.path, file.worktree, recheck]);

  useEffect(() => {
    if (check && check.kind !== 'text') onDirty?.(false);
  }, [check, onDirty]);

  if (error) return <p className="panel-error">{error.code === 'forbidden' ? (refusalKey(error.code, error.message) === 'refusal.toolConfig' ? t('editor.toolConfig') : t('editor.notShared')) : t('code.readFailed', { message: error.message })}</p>;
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
