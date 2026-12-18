// The hosted page's home: type a workspace's code, see whose owner is being asked, open a workspace (one this browser
// is in, or one on a computer of the account), and how to connect a computer.
import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { JoinPending, WorkspaceId } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { OtherComputersCard, useComputers } from '../app/Computers.tsx';
import { useApp } from '../app/context.tsx';
import { useT } from '../i18n/i18n.ts';
import type { AppModel } from '../state/model.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { Icon } from '../ui/icons.tsx';
import { Button, Field, IconButton, OnlineGlyph, TextInput, cx, useInterval } from '../ui/kit.tsx';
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

/** A line of a terminal to run on a computer, with the button that copies it. */
function Command({ text }: { text: string }) {
  const t = useT();
  const copy = (): void => {
    navigator.clipboard.writeText(text).then(
      () => notify(t('common.copied')),
      () => notify(t('common.copyFailed'), 'error'),
    );
  };
  return (
    <div className="command">
      <code className="command-text">{text}</code>
      <IconButton icon="copy" label={t('web.copyCommand', { command: text })} onClick={copy} />
    </div>
  );
}

export function Home() {
  const { local } = useApp();
  const t = useT();
  const open = useOpenWorkspace();
  const status = useStore(local.status);
  const asked = useStore(pendingJoin);
  const computers = useComputers();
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
  const name = status?.account?.name ?? '';
  return (
    <div className="home">
      <header className="page-head">
        <h1>{name ? t('web.homeTitle', { name }) : t('web.homeTitleNoName')}</h1>
        <p className="page-lead">{t('web.homeLead')}</p>
      </header>

      <section className="home-join" aria-labelledby="home-join-title">
        <div className="home-join-text">
          <h2 id="home-join-title">{t('web.codeTitle')}</h2>
          <p>{t('web.codeLead')}</p>
        </div>
        <form className="home-code" onSubmit={(e) => void join(e)}>
          <Field label={t('web.codeLabel')} hint={asked !== null && typed === null ? t('web.codeFromLink') : t('web.codeHint')} error={error}>
            {(id, d) => (
              <div className="home-code-row">
                <TextInput id={id} aria-describedby={d} className="home-code-input" value={code} placeholder="ABCD-EFGH" autoFocus autoComplete="off" spellCheck={false} onChange={(e) => setTyped(e.target.value)} />
                <Button variant="primary" size="lg" type="submit" disabled={busy || code.trim() === ''}>
                  {busy ? t('join.joining') : t('web.codeSubmit')}
                </Button>
              </div>
            )}
          </Field>
        </form>
        {joins.length > 0 && (
          <ul className="home-joins" aria-live="polite">
            {joins.map((j) => (
              <li key={j.workspace} className={cx('home-waiting', !j.waiting && 'home-waiting-failed')}>
                {j.waiting ? <span className="spinner" aria-hidden="true" /> : <Icon name="close" />}
                <span className="home-waiting-text">
                  <strong>{j.name}</strong>
                  <span>{joinState(t, j)}</span>
                </span>
                <Button size="sm" onClick={() => cancel(j.workspace)}>
                  {j.waiting ? t('common.cancel') : t('common.dismiss')}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {workspaces.length > 0 && (
        <section className="home-section" aria-labelledby="home-ws-title">
          <h2 id="home-ws-title" className="home-title">
            {t('web.workspacesTitle')}
          </h2>
          <ul className="tiles">
            {workspaces.map((w) => (
              <li key={w.id}>
                <button type="button" className="tile" aria-label={t('web.openWorkspace', { name: w.name })} onClick={() => open(w.id)}>
                  <span className="tile-icon" aria-hidden="true">
                    {initial(w.name)}
                  </span>
                  <span className="tile-main">
                    <strong>{w.name}</strong>
                    <span className="tile-sub">
                      <OnlineGlyph online={w.online} />
                      {w.online ? t('sidebar.relayOnline') : t('sidebar.relayOffline')}
                    </span>
                  </span>
                  <Icon name="chevronRight" />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {/* Without a computer yet, the card below says how one comes to be here. */}
      {computers.length > 0 && <OtherComputersCard />}

      <details className="home-connect" open={computers.length === 0 || undefined}>
        <summary>
          <span className="home-connect-title">{t('web.connectTitle')}</span>
          <span className="home-connect-lead">{t('web.connectLead')}</span>
          <Icon name="chevronDown" />
        </summary>
        <ol className="steps">
          <li>
            <span className="step-text">{t('web.connectInstall')}</span>
            <Command text="curl -fsSL https://smurg.ai/install.sh | sh" />
          </li>
          <li>
            <span className="step-text">{t('web.connectLogin')}</span>
            <Command text="smurg login" />
          </li>
          <li>
            <span className="step-text">{t('web.connectCreate')}</span>
            <Command text="smurg workspace create ." />
          </li>
        </ol>
        <p className="field-hint">{t('web.connectCode')}</p>
      </details>
    </div>
  );
}

/** The letter of a workspace's tile. */
function initial(name: string): string {
  return ([...name.trim()][0] ?? '?').toUpperCase();
}

function joinState(t: ReturnType<typeof useT>, j: JoinPending): string {
  if (!j.waiting) return j.error ?? '';
  return j.last_error ? t('web.joinWaitingTrouble', { message: j.last_error }) : t('web.joinWaiting');
}
