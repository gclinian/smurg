// The hosted page's home: how to create a workspace (web/CreateWorkspace.tsx), type a workspace's code and see whose
// owner is being asked, open a workspace (each one once, however many computers of the account are in it:
// web/workspaces.ts), and the account's computers with the way to connect another.
import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import type { ComputerView, JoinPending, WorkspaceId } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { SeenText, shownName, useComputers } from '../app/Computers.tsx';
import { useApp } from '../app/context.tsx';
import { useOpenWorkspace } from '../app/navigation.ts';
import { useT } from '../i18n/i18n.ts';
import { ForgetComputer } from '../app/ForgetComputer.tsx';
import { closedReason } from '../state/computers.ts';
import type { AppModel } from '../state/model.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { hueClass, initialOf } from '../ui/hue.ts';
import { Icon } from '../ui/icons.tsx';
import { Button, Field, IconButton, OnlineGlyph, TextInput, cx, useInterval } from '../ui/kit.tsx';
import { stoppedWorkspaces, plan } from '../state/plan.ts';
import { PlanBanner } from './plan/PlanBanner.tsx';
import { Command } from './Command.tsx';
import { CreateWorkspace } from './CreateWorkspace.tsx';
import { DeleteWorkspaceDialog } from './DeleteWorkspace.tsx';
import { INSTALL, TERMINAL, guessOs, type Os } from './create-steps.ts';
import { homeOpen, pendingJoin } from './home-state.ts';
import { homeWorkspaces, type HomeWorkspace } from './workspaces.ts';

const NO_JOINS: readonly JoinPending[] = [];
/** How often the core is asked about the workspaces the person waits for. */
const WAIT_POLL_MS = 1_500;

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
  const openWorkspace = useOpenWorkspace();
  const open = (id: WorkspaceId): void => openWorkspace(null, id);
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
  const computers = useComputers();
  const list = useMemo(() => homeWorkspaces(status), [status]);
  const localName = status?.machine_name ?? '';
  const nameOf = (computer: ComputerView): string => shownName(computer, computers, localName);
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
      if (id) open(null, id);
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
  const account = useStore(plan);
  // Not shared: the account's own (the plan says so), and the ones of others this browser is in (their relay said so).
  const stopped = new Set([...stoppedWorkspaces(account), ...(status?.workspaces ?? []).filter((w) => w.unshared).map((w) => w.id)]);
  const joins = status?.joins ?? NO_JOINS;
  const name = status?.account?.name ?? '';
  // The system of the computer that gets smurg: one choice for every line of the page that depends on it.
  const [os, setOs] = useState<Os>(guessOs);
  const [deleting, setDeleting] = useState<HomeWorkspace | null>(null);
  return (
    <div className="home">
      <header className="page-head">
        <h1>{name ? t('web.homeTitle', { name }) : t('web.homeTitleNoName')}</h1>
        <p className="page-lead">{t('web.homeLead')}</p>
      </header>

      <PlanBanner />

      {status !== null && <CreateWorkspace hasWorkspaces={list.length > 0} os={os} onOs={setOs} />}

      <section className="home-join" aria-labelledby="home-join-title">
        <div className="home-join-text">
          <h2 id="home-join-title">{t('web.codeTitle')}</h2>
          <p>{t('web.codeLead')}</p>
        </div>
        <form className="home-code" onSubmit={(e) => void join(e)}>
          <Field label={t('web.codeLabel')} hint={asked !== null && typed === null ? t('web.codeFromLink') : t('web.codeHint')} error={error}>
            {(id, d) => (
              // The keyboard starts in the field only when a link brought a code: otherwise the page would open
              // scrolled down to it, past "Create a workspace".
              <div className="home-code-row">
                <TextInput id={id} aria-describedby={d} className="home-code-input" value={code} placeholder="ABCD-EFGH" autoFocus={asked !== null} autoComplete="off" spellCheck={false} onChange={(e) => setTyped(e.target.value)} />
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

      <section className="home-section" aria-labelledby="home-ws-title">
        <h2 id="home-ws-title" className="home-title">
          {t('web.workspacesTitle')}
        </h2>
        {list.length === 0 ? (
          <p className="home-none">{t('web.workspacesNone')}</p>
        ) : (
          <ul className="tiles">
            {list.map((w) => {
              const through = w.routes.filter((r) => r.computer !== null);
              const own = w.routes.find((r) => r.machine === null);
              const why = w.best === null ? (w.routes[0]?.closed ?? null) : null;
              return (
                <li key={w.id} className="tile-item">
                  <button
                    type="button"
                    className={cx('tile', hueClass(w.id), w.best === null && 'tile-closed')}
                    aria-label={t('web.openWorkspace', { name: w.name })}
                    aria-disabled={w.best === null || undefined}
                    onClick={() => w.best && open(w.best.machine, w.id)}
                  >
                    <span className="tile-icon chip" aria-hidden="true">
                      {initialOf(w.name)}
                    </span>
                    <span className="tile-main">
                      <strong>{w.name}</strong>
                      {/* The account's computers that are in it; a workspace only this browser is in says whether it is reached. */}
                      <span className="tile-sub">
                        {through.map((r) => (
                          <span key={r.machine} className="tile-route">
                            <OnlineGlyph online={r.closed === null} />
                            {r.computer ? nameOf(r.computer) : ''}
                          </span>
                        ))}
                        {through.length === 0 && own && (
                          <span className="tile-route">
                            <OnlineGlyph online={own.online} />
                            {own.online ? t('sidebar.relayOnline') : t('sidebar.relayOffline')}
                          </span>
                        )}
                      </span>
                      {why && <span className="tile-why">{t(why)}</span>}
                    </span>
                  </button>
                  {stopped.has(w.id) && <span className="tile-mark">{t('plan.tileStopped')}</span>}
                  {/* Beside the tile, not in it: a button cannot hold a button. */}
                  <IconButton icon="trash" className="tile-delete" label={t(through.length > 0 ? 'deleteWs.tile' : 'deleteWs.tileLeave', { name: w.name })} onClick={() => setDeleting(w)} />
                </li>
              );
            })}
          </ul>
        )}
      </section>

      {deleting && <DeleteWorkspaceDialog key={deleting.id} workspace={deleting} onClose={() => setDeleting(null)} />}

      <details className="home-connect">
        <summary>
          <span className="home-connect-title">{t('web.computersTitle')}</span>
          <span className="home-connect-lead">{computers.length === 0 ? t('web.connectLead') : t('web.computersLead', { n: computers.length })}</span>
          <Icon name="chevronDown" />
        </summary>
        {computers.length > 0 && (
          <ul className="home-computers">
            {computers.map((c) => {
              const reason = closedReason(c);
              const count = (c.workspaces ?? []).length;
              return (
                <li key={c.machine_id} className="home-computer">
                  <span className="home-computer-head">
                    <Icon name="laptop" size={14} />
                    <strong>{c.name}</strong>
                    <SeenText computer={c} />
                    {c.version && <span className="computer-version">smurg {c.version}</span>}
                    <span className="mono muted">{c.fingerprint}</span>
                  </span>
                  <span className="home-computer-note">{reason ? t(reason) : count === 0 ? t('computers.noWorkspaces') : t('web.computerWorkspaces', { n: count })}</span>
                  {/* A computer in no workspace is opened by itself: a workspace is made there. */}
                  {!reason && count === 0 && (
                    <Button size="sm" aria-label={t('computers.openComputer', { name: nameOf(c) })} onClick={() => open(c.machine_id)}>
                      {t('computers.open')}
                    </Button>
                  )}
                  {!c.online && <ForgetComputer computer={c} name={nameOf(c)} />}
                </li>
              );
            })}
          </ul>
        )}
        {computers.length > 0 && <h3 className="home-sub">{t('web.connectAnother')}</h3>}
        <ol className="steps">
          <li>
            <span className="step-text">{t('web.connectInstall')}</span>
            <Command text={INSTALL[os]} />
          </li>
          <li>
            <span className="step-text">{t('web.connectSetup')}</span>
            <Command text={TERMINAL.setup} />
          </li>
        </ol>
        <p className="field-hint">{t('web.connectThen')}</p>
      </details>
    </div>
  );
}

function joinState(t: ReturnType<typeof useT>, j: JoinPending): string {
  if (!j.waiting) return j.error ?? '';
  return j.last_error ? t('web.joinWaitingTrouble', { message: j.last_error }) : t('web.joinWaiting');
}
