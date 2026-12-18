// The computers of one account in the window (DESIGN.md section 6a): the picker in the sidebar's head, the top
// bar's "On <computer>" with the way back, the banner when the link to that computer is lost, the banner for a
// computer that waits for approval here, and the welcome page's card of the other computers.
import { useState } from 'react';
import type { ComputerView, MachineId, WorkspaceId } from '../api/generated/index.ts';
import { explainError } from '../api/refusals.ts';
import { useT, type Key } from '../i18n/i18n.ts';
import { closedReason, computersOf } from '../state/computers.ts';
import { hasComputers } from '../state/model.ts';
import { notify } from '../state/notices.ts';
import { createStore, memo, useStore } from '../state/store.ts';
import { confirmAction } from '../ui/confirm.tsx';
import { formatAgo } from '../ui/format.ts';
import { Icon } from '../ui/icons.tsx';
import { Button, OnlineGlyph, Select } from '../ui/kit.tsx';
import { homeOpen } from '../web/home-state.ts';
import { homeWorkspaces } from '../web/workspaces.ts';
import { useApp, useWeb } from './context.tsx';
import { useOpenWorkspace } from './navigation.ts';

const selectComputers = memo(computersOf);
const selectWorkspaces = memo(homeWorkspaces);

/** The account's other computers, as this computer's daemon lists them now. */
export function useComputers(): readonly ComputerView[] {
  const { local } = useApp();
  return useStore(local.status, selectComputers);
}

/**
 * How each other computer is called on screen: its name, and its fingerprint after it when another computer of the
 * account (this one included) has the same name, as computers named after the same host name do.
 */
export function shownName(computer: ComputerView, computers: readonly ComputerView[], localName: string): string {
  const twin = computer.name === localName || computers.some((c) => c !== computer && c.name === computer.name);
  return twin ? `${computer.name} · ${computer.fingerprint}` : computer.name;
}

/** shownName for every computer at once (`machine -> name`). */
function useShownNames(): (computer: ComputerView) => string {
  const { local } = useApp();
  const computers = useComputers();
  const localName = useStore(local.status, (s) => s?.machine_name ?? '');
  return (computer) => shownName(computer, computers, localName);
}

/** The name of the computer the window shows (another computer's), as the best source says it. */
export function useViewedName(): string | null {
  const { machine, model } = useApp();
  const computers = useComputers();
  const nameOf = useShownNames();
  const remoteName = useStore(model.status, (s) => s?.machine_name ?? null);
  if (machine === null) return null;
  const listed = computers.find((c) => c.machine_id === machine);
  return listed ? nameOf(listed) : (remoteName ?? machine.slice(0, 8));
}

/** The picker's group label of a computer that cannot be opened now. */
function closedGroupKey(computer: ComputerView): Key {
  if (computer.lets_you === 'waiting') return 'computers.groupWaiting';
  if (computer.lets_you === 'blocked') return 'computers.groupBlocked';
  if (computer.lets_you === 'off') return 'computers.groupOff';
  if (!computer.online) return 'computers.groupOffline';
  return 'computers.groupUnknown';
}

const LOCAL = 'local';
const optionValue = (machine: MachineId | null, workspace: WorkspaceId | null): string => `${machine ?? LOCAL}|${workspace ?? ''}`;

/**
 * One control for the computer and the workspace: this computer's workspaces, then each other computer of the
 * account with its own. A workspace of another computer opens that computer on it; a computer that cannot be
 * opened now is listed with the reason and nothing in it can be chosen. Without any other computer and with at
 * most one workspace it is the workspace's name, as before.
 */
export function ComputerPicker() {
  const { local, model, machine, views } = useApp();
  const { web } = useWeb();
  const t = useT();
  const computers = useComputers();
  const nameOf = useShownNames();
  const localStatus = useStore(local.status);
  const viewedStatus = useStore(model.status);
  const workspaceId = useStore(model.workspaceId);
  const localWorkspaces = localStatus?.workspaces ?? [];
  const current = optionValue(machine, workspaceId);
  const workspace = viewedStatus?.workspaces.find((w) => w.id === workspaceId) ?? null;
  if (computers.length === 0 && localWorkspaces.length <= 1 && machine === null) {
    return (
      <span className="ws-name" title={workspace?.folder}>
        {workspace?.name ?? t('sidebar.noWorkspace')}
      </span>
    );
  }
  const choose = (value: string): void => {
    const [m, ws] = value.split('|') as [string, string];
    views.open(m === LOCAL ? null : m, ws || undefined);
  };
  const localName = localStatus?.machine_name ?? '';
  return (
    <Select aria-label={t('computers.pickerLabel')} className="computer-picker" value={current} onChange={(e) => choose(e.target.value)} title={workspace?.folder}>
      {/* A browser that is in no workspace itself has nothing to list here. */}
      {(!web || localWorkspaces.length > 0 || machine === null) && (
      <optgroup label={t('computers.groupThis', { name: localName })}>
        {localWorkspaces.map((w) => (
          <option key={w.id} value={optionValue(null, w.id)}>
            {w.damaged ? t('workspace.damagedOption', { name: w.name }) : w.name}
          </option>
        ))}
        {localWorkspaces.length === 0 && <option value={optionValue(null, null)}>{t('sidebar.noWorkspace')}</option>}
      </optgroup>
      )}
      {computers.map((c) => {
        const closed = closedReason(c) !== null;
        // The computer shown lists its workspaces itself (newer than what it last told this computer).
        const shown = c.machine_id === machine ? (viewedStatus?.workspaces ?? c.workspaces ?? []) : (c.workspaces ?? []);
        if (closed) {
          return (
            <optgroup key={c.machine_id} label={t(closedGroupKey(c), { name: nameOf(c) })}>
              <option value={`closed|${c.machine_id}`} disabled>
                {t('computers.optionClosed')}
              </option>
            </optgroup>
          );
        }
        return (
          <optgroup key={c.machine_id} label={nameOf(c)}>
            {shown.map((w) => (
              <option key={w.id} value={optionValue(c.machine_id, w.id)}>
                {w.name}
              </option>
            ))}
            {shown.length === 0 && <option value={optionValue(c.machine_id, null)}>{t('computers.optionNoWorkspace', { name: nameOf(c) })}</option>}
          </optgroup>
        );
      })}
      {/* The computer shown, while this computer's list does not have it (yet). */}
      {machine !== null && !computers.some((c) => c.machine_id === machine) && (
        <optgroup label={viewedStatus?.machine_name ?? machine.slice(0, 8)}>
          {(viewedStatus?.workspaces ?? []).map((w) => (
            <option key={w.id} value={optionValue(machine, w.id)}>
              {w.name}
            </option>
          ))}
          {(viewedStatus?.workspaces ?? []).length === 0 && <option value={optionValue(machine, null)}>{t('sidebar.noWorkspace')}</option>}
        </optgroup>
      )}
    </Select>
  );
}

/** In the top bar while another computer is shown: its name, always, and the way back. */
export function ViewedComputer() {
  const { machine, views } = useApp();
  const { web } = useWeb();
  const t = useT();
  const name = useViewedName();
  // The hosted page goes back by its home page, and says which of the workspace's computers it works through.
  if (web) return <WorkspaceRoute />;
  if (machine === null || name === null) return null;
  return (
    <div className="viewed-computer" role="status" title={t('computers.onHint', { name })}>
      <Icon name="laptop" size={14} />
      <strong>{t('computers.on', { name })}</strong>
      <Button size="sm" onClick={() => views.back()}>
        {t('computers.back')}
      </Button>
    </div>
  );
}

const BROWSER = 'browser';

/**
 * The hosted page's top bar, in a workspace: the computer of the account the page works through (its inbox, mail and
 * tasks are that computer's, and sessions started here run there). A workspace that several computers of the account
 * are in, or this browser too, gets the choice between them.
 */
function WorkspaceRoute() {
  const { local, model, machine } = useApp();
  const t = useT();
  const open = useOpenWorkspace();
  const name = useViewedName();
  const nameOf = useShownNames();
  const workspaceId = useStore(model.workspaceId);
  const routes = useStore(local.status, selectWorkspaces).find((w) => w.id === workspaceId)?.routes ?? [];
  const ways = routes.filter((r) => r.closed === null || r.machine === machine);
  if (workspaceId === null || ways.length < 2 || !ways.some((r) => r.machine === machine)) {
    if (machine === null || name === null) return null;
    return (
      <div className="viewed-computer" role="status" title={t('computers.onHint', { name })}>
        <Icon name="laptop" size={14} />
        <strong>{t('computers.on', { name })}</strong>
      </div>
    );
  }
  return (
    <div className="viewed-computer" title={name === null ? undefined : t('computers.onHint', { name })}>
      <Icon name="laptop" size={14} />
      <Select
        aria-label={t('web.routeLabel')}
        className="route-picker"
        value={machine ?? BROWSER}
        onChange={(e) => open(e.target.value === BROWSER ? null : e.target.value, workspaceId)}
      >
        {ways.map((r) => (
          <option key={r.machine ?? BROWSER} value={r.machine ?? BROWSER}>
            {r.computer ? t('computers.on', { name: nameOf(r.computer) }) : t('web.thisBrowser')}
          </option>
        ))}
      </Select>
    </div>
  );
}

/** The link to the computer shown is not up: why (the daemon's words), that it is tried again, and the way back. */
export function LinkBanner() {
  const { machine, model, views } = useApp();
  const { web } = useWeb();
  const t = useT();
  const name = useViewedName();
  const c = useStore(model.connection);
  if (machine === null || name === null || c.state === 'connected') return null;
  const lost = c.state === 'disconnected';
  const text = !lost
    ? t('computers.linkConnecting', { name })
    : c.retry_in_ms !== undefined
      ? t('computers.linkLostRetry', { name, seconds: Math.max(1, Math.round(c.retry_in_ms / 1000)) })
      : t('computers.linkLost', { name });
  return (
    <div className={lost ? 'banner banner-error' : 'banner'} role={lost ? 'alert' : 'status'}>
      <span>{text}</span>
      {lost && c.message && <span className="banner-detail">{c.message}</span>}
      <Button
        size="sm"
        onClick={() => {
          views.back();
          // The hosted page: to its home, where the other workspaces and computers are.
          if (web) homeOpen.set(true);
        }}
      >
        {t('computers.back')}
      </Button>
    </div>
  );
}

/** Computers whose approval banner was put off with Later (until the app starts again). */
export const laterComputers = createStore<ReadonlySet<MachineId>>(new Set());

/** A computer of the account waits for approval on this computer: allow it, block it, or decide later. */
export function WaitingComputerBanner() {
  const { local } = useApp();
  const t = useT();
  const computers = useComputers();
  const later = useStore(laterComputers);
  const [busy, setBusy] = useState(false);
  const waiting = computers.find((c) => c.access === 'waiting' && !later.has(c.machine_id));
  if (!waiting) return null;
  const act = async (allow: boolean): Promise<void> => {
    if (!allow) {
      const yes = await confirmAction({ title: t('computers.blockConfirm', { name: waiting.name }), body: t('computers.blockConfirmBody', { name: waiting.name }), confirm: t('computers.block'), danger: true });
      if (!yes) return;
    }
    setBusy(true);
    try {
      if (allow) await local.allowComputer(waiting.machine_id);
      else await local.blockComputer(waiting.machine_id);
    } catch (error) {
      notify(t('computers.actionFailed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="banner banner-update" role="status">
      <span>{t('computers.waitingBanner', { name: waiting.name, fingerprint: waiting.fingerprint })}</span>
      <Button size="sm" variant="primary" disabled={busy} onClick={() => void act(true)}>
        {t('computers.allow')}
      </Button>
      <Button size="sm" disabled={busy} onClick={() => void act(false)}>
        {t('computers.block')}
      </Button>
      <Button size="sm" variant="ghost" onClick={() => laterComputers.set((s) => new Set([...s, waiting.machine_id]))}>
        {t('computers.later')}
      </Button>
    </div>
  );
}

/** Online, or when it was last seen. */
export function SeenText({ computer }: { computer: ComputerView }) {
  const t = useT();
  return (
    <span className="computer-seen">
      <OnlineGlyph online={computer.online} />
      <span>{computer.online ? t('computers.online') : t('computers.lastSeen', { when: formatAgo(computer.last_seen) })}</span>
    </span>
  );
}

/**
 * The welcome page's card: the other computers of the account and their workspaces, each with Open; or how a
 * computer comes to be listed. Only on this computer's own welcome page.
 */
export function OtherComputersCard() {
  const { local, views: all } = useApp();
  const views = {
    open: (machine: MachineId, workspace?: WorkspaceId): void => {
      homeOpen.set(false);
      all.open(machine, workspace);
    },
  };
  const t = useT();
  const computers = useComputers();
  const nameOf = useShownNames();
  const supported = useStore(local.status, hasComputers);
  const loggedIn = useStore(local.status, (s) => Boolean(s?.account));
  if (!supported || !loggedIn) return null;
  return (
    <div className="onboard-card">
      <h3 className="section-title">{t('computers.otherTitle')}</h3>
      {computers.length === 0 ? (
        <p className="section-lead">{t('computers.otherNone')}</p>
      ) : (
        <>
          <p className="section-lead">{t('computers.otherLead')}</p>
          <ul className="computer-cards">
            {computers.map((c) => {
              const reason = closedReason(c);
              const workspaces = c.workspaces ?? [];
              return (
                <li key={c.machine_id} className="computer-card">
                  <div className="computer-card-head">
                    <Icon name="laptop" size={14} />
                    <strong>{c.name}</strong>
                    <SeenText computer={c} />
                    <span className="mono muted">{c.fingerprint}</span>
                  </div>
                  {reason ? (
                    <p className="field-hint">{t(reason)}</p>
                  ) : workspaces.length === 0 ? (
                    <div className="computer-ws">
                      <span className="muted">{t('computers.noWorkspaces')}</span>
                      <Button size="sm" aria-label={t('computers.openComputer', { name: nameOf(c) })} onClick={() => views.open(c.machine_id)}>
                        {t('computers.open')}
                      </Button>
                    </div>
                  ) : (
                    <ul className="computer-ws-list">
                      {workspaces.map((w) => (
                        <li key={w.id} className="computer-ws">
                          <span className="computer-ws-name">{w.name}</span>
                          <span className="mono muted computer-ws-folder">{w.folder}</span>
                          <Button size="sm" variant="primary" aria-label={t('computers.openLabel', { workspace: w.name, name: nameOf(c) })} onClick={() => views.open(c.machine_id, w.id)}>
                            {t('computers.open')}
                          </Button>
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
    </div>
  );
}
