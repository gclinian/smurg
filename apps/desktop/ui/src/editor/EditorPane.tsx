// The editor boundary of code mode. Today: a read-only viewer over `files.read`. The shared editor (Monaco with
// y-monaco over `doc.*`, DESIGN.md section 10) replaces the body of EditorPane later with the same props, so code
// mode does not change.
import { useEffect, useState } from 'react';
import { fromBase64 } from '../api/base64.ts';
import type { FileRef, MachineId } from '../api/generated/index.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { formatBytes, formatTime } from '../ui/format.ts';
import { Badge, Empty } from '../ui/kit.tsx';

export interface EditorProps {
  readonly machine: MachineId;
  readonly file: FileRef;
  /** The caller may edit (this machine, or the `editor` role there). The viewer ignores it for now. */
  readonly writable: boolean;
  /** Bumped when a `files` event names this file. */
  readonly revision: number;
}

/** Larger files are not shown in the viewer. */
export const VIEWER_MAX_BYTES = 1024 * 1024;

type Loaded = { kind: 'text'; text: string; modified: number; size: number } | { kind: 'binary'; size: number; modified: number } | { kind: 'large'; size: number; modified: number };

/** Text when it decodes as UTF-8 without NUL bytes; binary otherwise. */
export function classify(bytes: Uint8Array): { kind: 'text'; text: string } | { kind: 'binary' } {
  if (bytes.includes(0)) return { kind: 'binary' };
  try {
    return { kind: 'text', text: new TextDecoder('utf-8', { fatal: true }).decode(bytes) };
  } catch {
    return { kind: 'binary' };
  }
}

export function EditorPane({ machine, file, revision }: EditorProps) {
  const { model } = useApp();
  const t = useT();
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setError(null);
    model.transport
      .request('files.read', { ...model.machineParam(machine), file })
      .then((result) => {
        if (!live) return;
        const bytes = fromBase64(result.data);
        if (bytes.length > VIEWER_MAX_BYTES) setLoaded({ kind: 'large', size: bytes.length, modified: result.modified });
        else {
          const c = classify(bytes);
          setLoaded(c.kind === 'text' ? { kind: 'text', text: c.text, modified: result.modified, size: bytes.length } : { kind: 'binary', size: bytes.length, modified: result.modified });
        }
      })
      .catch((e: unknown) => live && setError(toTransportError(e).message));
    return () => {
      live = false;
    };
  }, [model, machine, file.path, file.worktree, revision]);

  return (
    <div className="editor">
      <header className="editor-head">
        <span className="mono editor-path">{file.path}</span>
        <Badge>{t('code.readOnly')}</Badge>
        {loaded && (
          <span className="muted">
            {formatBytes(loaded.size)} · {formatTime(loaded.modified)}
          </span>
        )}
      </header>
      {error ? (
        <p className="panel-error">{t('code.readFailed', { message: error })}</p>
      ) : !loaded ? (
        <p className="panel-note">{t('common.loading')}</p>
      ) : loaded.kind === 'text' ? (
        <div className="code-view" role="region" aria-label={t('code.contents', { path: file.path })} tabIndex={0}>
          <ol className="code-lines">
            {loaded.text.split('\n').map((line, i, all) =>
              i === all.length - 1 && line === '' ? null : (
                <li key={i}>
                  <code>{line || ' '}</code>
                </li>
              ),
            )}
          </ol>
        </div>
      ) : (
        <Empty icon="file" title={loaded.kind === 'binary' ? t('code.binary') : t('code.tooLarge')}>
          <p>{t('code.notShown')}</p>
        </Empty>
      )}
      <p className="panel-note">{t('code.editorLater')}</p>
    </div>
  );
}
