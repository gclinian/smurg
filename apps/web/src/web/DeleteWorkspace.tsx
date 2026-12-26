// The question before a workspace is deleted or left (web/delete-plan.ts says what will happen, this asks and does it).
import { useEffect, useState } from 'react';
import { explainError } from '../api/refusals.ts';
import { toTransportError } from '../api/transport.ts';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { Button, Dialog } from '../ui/kit.tsx';
import { Command } from './Command.tsx';
import { endCommand, planDelete, runDelete, type DeletePlan } from './delete-plan.ts';
import type { HomeWorkspace } from './workspaces.ts';

export function DeleteWorkspaceDialog({ workspace, onClose, onDone }: { workspace: HomeWorkspace; onClose: () => void; onDone?: () => void }) {
  const { views } = useApp();
  const t = useT();
  // What was on the page when the question was asked: the list moves under it while the workspace goes.
  const [asked] = useState(workspace);
  const [plan, setPlan] = useState<DeletePlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Counts the questions: a session that started since the last one makes a new one. */
  const [round, setRound] = useState(0);
  useEffect(() => {
    let live = true;
    planDelete(views, asked, t('deleteWs.browser')).then(
      (p) => live && setPlan(p),
      (e: unknown) => live && setError(explainError(e)),
    );
    return () => {
      live = false;
    };
  }, [views, asked, round, t]);

  const { name } = asked;
  const run = async (p: DeletePlan): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      const { kept } = await runDelete(views, p);
      const said = p.kind === 'delete' ? 'deleteWs.doneDelete' : p.kind === 'leave' ? 'deleteWs.doneLeave' : 'deleteWs.doneClear';
      notify(t(said, { name }));
      for (const k of kept) notify(t('deleteWs.kept', { computer: k.name, message: explainError(k.error) }), 'error');
      onClose();
      onDone?.();
    } catch (e) {
      setBusy(false);
      if (toTransportError(e).code === 'conflict') {
        // A session started there since the person was asked: nothing is gone yet, and the new list names it.
        setPlan(null);
        setRound((n) => n + 1);
        return;
      }
      setError(explainError(e));
    }
  };

  const can = plan !== null && (plan.kind !== 'unreachable' || plan.forget.length > 0) && plan.older.length === 0;
  // What stands in the way is done on that computer: then the question is asked again.
  const again = plan !== null && !can;
  const button = plan?.kind === 'leave' ? 'deleteWs.buttonLeave' : plan?.kind === 'away' || plan?.kind === 'clear' || plan?.kind === 'unreachable' ? 'deleteWs.buttonClear' : 'deleteWs.buttonDelete';
  const title = plan?.kind === 'leave' ? 'deleteWs.titleLeave' : plan?.kind === 'away' || plan?.kind === 'unreachable' ? 'deleteWs.titleAway' : plan?.kind === 'clear' ? 'deleteWs.titleClear' : 'deleteWs.titleDelete';
  return (
    <Dialog
      open
      title={t(title, { name })}
      onClose={() => !busy && onClose()}
      footer={
        <>
          <Button variant="ghost" onClick={onClose} disabled={busy} data-autofocus="">
            {t(plan !== null && !can ? 'common.close' : 'common.cancel')}
          </Button>
          {again && (
            <Button
              variant="primary"
              onClick={() => {
                setPlan(null);
                setError(null);
                setRound((n) => n + 1);
              }}
            >
              {t('deleteWs.again')}
            </Button>
          )}
          {(plan === null || can) && (
            <Button variant="danger" disabled={busy || plan === null} onClick={() => plan && void run(plan)}>
              {t(busy ? 'deleteWs.busy' : button)}
            </Button>
          )}
        </>
      }
    >
      {plan === null && error === null && (
        <p className="confirm-text delete-asking" role="status">
          <span className="spinner" aria-hidden="true" />
          {t('deleteWs.asking')}
        </p>
      )}
      {plan && <PlanText plan={plan} />}
      {error && (
        <p className="form-error" role="alert">
          {t('deleteWs.failed', { message: error })}
        </p>
      )}
    </Dialog>
  );
}

function PlanText({ plan }: { plan: DeletePlan }) {
  const t = useT();
  const list = (names: readonly string[]): string => names.join(t('deleteWs.comma'));
  const places = list(plan.places.map((p) => p.name));
  const ends = plan.places.flatMap((p) => p.ends.map((s) => `${p.name}/${s}`));
  const keeps = plan.places.flatMap((p) => p.keeps.map((s) => `${p.name}/${s}`));
  const lines: string[] = [];
  switch (plan.kind) {
    case 'delete':
      lines.push(plan.members > 1 ? t('deleteWs.deleteAll', { n: plan.members }) : t('deleteWs.deleteOwn'), t('deleteWs.files'));
      break;
    case 'leave':
      lines.push(t('deleteWs.leave', { owner: plan.owner, places }), t('deleteWs.filesOwn'));
      break;
    case 'away':
      lines.push(plan.away.length > 0 ? t('deleteWs.away', { computers: list(plan.away) }) : t('deleteWs.awayUnknown'), t('deleteWs.awayClear', { places }));
      break;
    case 'clear':
      lines.push(t('deleteWs.clear', { places }), t('deleteWs.filesOwn'));
      break;
    case 'unreachable':
      lines.push(t('deleteWs.unreachable', { computers: list(plan.away) }));
      if (plan.forget.length > 0) lines.push(t('deleteWs.forget'));
      break;
  }
  if (plan.kind !== 'away' && plan.kind !== 'unreachable' && plan.away.length > 0) lines.push(t('deleteWs.awayKeep', { computers: list(plan.away) }));
  return (
    <>
      {lines.map((line) => (
        <p key={line} className="confirm-text">
          {line}
        </p>
      ))}
      {ends.length > 0 && (
        <p className="confirm-text">
          <strong>{t('deleteWs.ends')}</strong> <span className="mono">{list(ends)}</span>
        </p>
      )}
      {keeps.length > 0 && (
        <p className="confirm-text">
          {t('deleteWs.keeps')} <span className="mono">{list(keeps)}</span>
        </p>
      )}
      {plan.leftover ? (
        <div className="delete-leftover" role="alert">
          <p>{t('deleteWs.leftover', { name: plan.leftover.name, old: plan.leftover.version, new: plan.leftover.newer })}</p>
          <p>{t('deleteWs.leftoverRun', { name: plan.leftover.name })}</p>
          <Command text={endCommand(plan.leftover.pid)} />
        </div>
      ) : (
        plan.older.length > 0 && (
          <p className="form-error" role="alert">
            {t('deleteWs.older', { computers: list(plan.older.map((o) => `${o.name} (${o.version})`)) })}
          </p>
        )
      )}
    </>
  );
}
