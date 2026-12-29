// The workspace's code (DESIGN.md section 4): what the owner gives to people so that they can ask to come in from
// the hosted page or with `smurg join`. Nobody comes in with it alone: the owner answers each person in the inbox.
import { useEffect, useState } from 'react';
import type { CodeResult } from '../../api/generated/index.ts';
import { API_CODE } from '../../api/generated/limits.ts';
import { explainError } from '../../api/refusals.ts';
import { useApp } from '../../app/context.tsx';
import { useT } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { useStore } from '../../state/store.ts';
import { beforeInvite } from '../../web/plan/actions.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { Button, IconButton } from '../../ui/kit.tsx';

export function CodeSection() {
  const { model } = useApp();
  const t = useT();
  const supported = useStore(model.status, (s) => (s?.api ?? 0) >= API_CODE);
  const workspace = useStore(model.workspaceId);
  const owner = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspace)?.owner ?? false);
  const [result, setResult] = useState<CodeResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const shown = supported && owner && workspace !== null;
  useEffect(() => {
    if (!shown) return;
    let live = true;
    setResult(null);
    setError(null);
    model.transport.request('code.get', { workspace }).then(
      (r) => live && setResult(r),
      (e: unknown) => live && setError(explainError(e)),
    );
    return () => {
      live = false;
    };
  }, [model, workspace, shown]);
  if (!shown) return null;
  const change = async (op: 'code.new' | 'code.off'): Promise<void> => {
    // The first code replaces nothing.
    if (result?.code) {
      const yes = await confirmAction(
        op === 'code.new'
          ? { title: t('code.newConfirm'), body: t('code.newConfirmBody'), confirm: t('code.new'), danger: true }
          : { title: t('code.offConfirm'), body: t('code.offConfirmBody'), confirm: t('code.off'), danger: true },
      );
      if (!yes) return;
    } else if (op === 'code.new' && !(await beforeInvite())) return;
    setBusy(true);
    setError(null);
    try {
      setResult(await model.transport.request(op, { workspace }));
    } catch (e) {
      setError(explainError(e));
    } finally {
      setBusy(false);
    }
  };
  const copy = (text: string): void => {
    navigator.clipboard.writeText(text).then(
      () => notify(t('common.copied')),
      () => notify(t('common.copyFailed'), 'error'),
    );
  };
  const link = result?.code && result.page ? `${result.page}/?code=${result.code}` : null;
  return (
    <section className="code-section" aria-labelledby="code-title">
      <h3 id="code-title" className="section-title">
        {t('code.title')}
      </h3>
      <p className="section-lead">{t('code.lead')}</p>
      {result?.code && (
        <div className="copy-row">
          <code className="login-code-value">{result.code}</code>
          <IconButton icon="copy" label={t('code.copy')} onClick={() => copy(result.code ?? '')} />
        </div>
      )}
      {link && (
        <div className="copy-row">
          <code className="copy-text">{link}</code>
          <IconButton icon="copy" label={t('code.copyLink')} onClick={() => copy(link)} />
        </div>
      )}
      {result && !result.code && <p className="panel-note">{t('code.none')}</p>}
      {error && <p className="panel-error">{error}</p>}
      <div className="card-actions">
        <Button size="sm" disabled={busy} onClick={() => void change('code.new')}>
          {result?.code ? t('code.new') : t('code.make')}
        </Button>
        {result?.code && (
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => void change('code.off')}>
            {t('code.off')}
          </Button>
        )}
      </div>
    </section>
  );
}
