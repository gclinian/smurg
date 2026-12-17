// The hosted page's home: type a workspace's code, see whose owner is being asked, open a workspace (one this browser
// is in, or one on a computer of the account), and how to connect a computer.
import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { JoinPending, WorkspaceId } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { OtherComputersCard } from '../app/Computers.tsx';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import type { AppModel } from '../state/model.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { Button, Field, OnlineGlyph, TextInput, useInterval } from '../ui/kit.tsx';
import { homeOpen, pendingJoin } from './home-state.ts';

const NO_JOINS: readonly JoinPending[] = [];
/** How often the core is asked about the workspaces the person waits for. */
const WAIT_POLL_MS = 1_500;

/** Opens a workspace this browser is in. */
function useOpenWorkspace(): (id: WorkspaceId) => void {
  const { local, views } = useApp();
  return (id) => {
    homeOpen.set(false);
    views.open(null, id);
    void local.selectWorkspace(id);
  };
}

/** Asks for a workspace: in at once, or its owner is asked. Throws when the code is wrong. */
async function askToJoin(local: AppModel, what: string): Promise<WorkspaceId | null> {
  const r = await local.transport.request('join.start', { link: what.trim(), folder: '' });
  await local.refreshStatus();
  return r.joined ? (r.workspace?.id ?? null) : null;
}

/** Follows the workspaces the person waits for, wherever they are in the app, and opens one that lets them in. */
export function useWebJoins(): void {
  const { local } = useApp();
  const t = useT();
  const open = useOpenWorkspace();
  const status = useStore(local.status);
  const asked = useStore(pendingJoin);
  const waiting = useRef(new Map<WorkspaceId, string>());
  const joins = status?.joins ?? NO_JOINS;
  useInterval(() => void local.refreshStatus(), joins.some((j) => j.waiting) ? WAIT_POLL_MS : null);
  useEffect(() => {
    for (const j of status?.joins ?? []) if (j.waiting) waiting.current.set(j.workspace, j.name);
    for (const [id] of waiting.current) {
      const inside = status?.workspaces.find((w) => w.id === id);
      const join = status?.joins?.find((j) => j.workspace === id);
      if (inside || !join?.waiting) waiting.current.delete(id);
      if (!inside) continue;
      notify(t('web.joined', { name: inside.name }));
      open(id);
    }
  });
  const ready = status !== null;
  useEffect(() => {
    if (!ready || asked === null) return;
    // Only shown, for the person to confirm: any page can send a browser to such an address.
    homeOpen.set(true);
  }, [ready, asked]);
}

export function Home() {
  const { local } = useApp();
  const t = useT();
  const open = useOpenWorkspace();
  const status = useStore(local.status);
  const asked = useStore(pendingJoin);
  const [typed, setTyped] = useState<string | null>(null);
  const code = typed ?? asked ?? '';
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const join = async (event: FormEvent): Promise<void> => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const id = await askToJoin(local, code);
      pendingJoin.set(null);
      setTyped(null);
      if (id) open(id);
    } catch (e) {
      setError(explainError(e));
    } finally {
      setBusy(false);
    }
  };
  const cancel = (id: WorkspaceId): void => {
    local.transport
      .request('workspace.remove', { workspace: id })
      .then(() => local.refreshStatus())
      .catch((e: unknown) => notify(explainError(e), 'error'));
  };
  const joins = status?.joins ?? NO_JOINS;
  const workspaces = status?.workspaces ?? [];
  return (
    <div className="onboard home">
      <h1>{t('web.homeTitle', { name: status?.account?.name ?? '' })}</h1>
      <div className="onboard-card">
        <h2 className="section-title">{t('web.codeTitle')}</h2>
        <form className="form home-code" onSubmit={(e) => void join(e)}>
          <Field label={t('web.codeLabel')} hint={asked !== null && typed === null ? t('web.codeFromLink') : t('web.codeHint')} error={error}>
            {(id, d) => <TextInput id={id} aria-describedby={d} value={code} placeholder="ABCD-EFGH" autoFocus autoComplete="off" spellCheck={false} onChange={(e) => setTyped(e.target.value)} />}
          </Field>
          <div>
            <Button variant="primary" type="submit" disabled={busy || code.trim() === ''}>
              {busy ? t('join.joining') : t('web.codeSubmit')}
            </Button>
          </div>
        </form>
        {joins.length > 0 && (
          <ul className="computer-ws-list home-joins" aria-live="polite">
            {joins.map((j) => (
              <li key={j.workspace} className="computer-ws">
                <span className="computer-ws-name">{j.name}</span>
                <span className="muted home-join-state">{joinState(t, j)}</span>
                <Button size="sm" onClick={() => cancel(j.workspace)}>
                  {j.waiting ? t('common.cancel') : t('common.dismiss')}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </div>
      {workspaces.length > 0 && (
        <div className="onboard-card">
          <h2 className="section-title">{t('web.workspacesTitle')}</h2>
          <ul className="computer-ws-list">
            {workspaces.map((w) => (
              <li key={w.id} className="computer-ws">
                <OnlineGlyph online={w.online} />
                <span className="computer-ws-name">{w.name}</span>
                <span className="home-join-state" />
                <Button size="sm" variant="primary" aria-label={t('web.openWorkspace', { name: w.name })} onClick={() => open(w.id)}>
                  {t('computers.open')}
                </Button>
              </li>
            ))}
          </ul>
        </div>
      )}
      <OtherComputersCard />
      <details className="onboard-card home-connect">
        <summary className="section-title">{t('web.connectTitle')}</summary>
        <p className="section-lead">{t('web.connectLead')}</p>
        <pre className="card-text">{'curl -fsSL https://smurg.ai/install.sh | sh\nsmurg login\nsmurg workspace create <folder>'}</pre>
        <p className="field-hint">{t('web.connectCode')}</p>
      </details>
    </div>
  );
}

function joinState(t: ReturnType<typeof useT>, j: JoinPending): string {
  if (!j.waiting) return j.error ?? '';
  return j.last_error ? t('web.joinWaitingTrouble', { message: j.last_error }) : t('web.joinWaiting');
}
