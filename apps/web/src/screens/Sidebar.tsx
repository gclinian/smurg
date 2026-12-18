// The tree: workspace -> members -> their machines (online or not) -> each machine's sessions with their status.
// On the hosted page its head is the way back to the home page and the workspace's name; beside the name, the
// button for the workspace's own settings.
// Enter or click shows a session in the focused pane, Shift+Enter / Shift+click (or the split button) beside it.
// Up and Down move between the sessions.
import type { KeyboardEvent } from 'react';
import { roleOn, thisMachineName } from '../api/adapters.ts';
import { AGENT_COMMAND, AGENT_NAME, sessionAgent } from '../api/agents.ts';
import type { MachineView, MemberView, SessionInfo } from '../api/generated/index.ts';
import { useApp, useWeb } from '../app/context.tsx';
import { useT, type Key } from '../i18n/i18n.ts';
import { useStore } from '../state/store.ts';
import { openSession } from '../state/ui.ts';
import { hueClass, initialOf } from '../ui/hue.ts';
import { Icon } from '../ui/icons.tsx';
import { Badge, IconButton, OnlineGlyph, StatusGlyph, cx } from '../ui/kit.tsx';
import { ComputerPicker } from '../app/Computers.tsx';
import { BackHome } from '../app/BackHome.tsx';
import { useNavigation } from '../app/navigation.ts';
import { SessionCloseButton } from '../terminal/SessionClose.tsx';

export function Sidebar() {
  const { model, ui, machine } = useApp();
  const { web, browser } = useWeb();
  const t = useT();
  const status = useStore(model.status);
  const workspaceId = useStore(model.workspaceId);
  const members = useStore(model.roster, (r) => r.members);
  const workspaces = status?.workspaces ?? [];
  const workspace = workspaces.find((w) => w.id === workspaceId) ?? null;
  const go = useNavigation();
  const settingsOn = useStore(ui, (s) => s.view === 'workspace');

  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('button.tree-session')];
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    if (index < 0) return;
    event.preventDefault();
    items[Math.max(0, Math.min(items.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)))]?.focus();
  };

  return (
    <nav className="sidebar" aria-label={t('sidebar.label')}>
      {/* The hosted page: the way back to the home page first, where its workspaces are chosen. */}
      {web && <BackHome className="sidebar-back" />}
      <div className="sidebar-head">
        {web ? (
          <>
            {/* The workspace's colour, the one its tile has on the home page. */}
            {workspace && (
              <span className={cx('chip', 'ws-chip', hueClass(workspace.id))} aria-hidden="true">
                {initialOf(workspace.name)}
              </span>
            )}
            <span className="ws-name" title={workspace?.folder}>
              {workspace?.name ?? t('sidebar.noWorkspace')}
            </span>
          </>
        ) : (
          <ComputerPicker />
        )}
        {/* The workspace's own settings (who may do what here, invites, leaving it): a toggle, beside its name. */}
        {workspace && (
          <button
            type="button"
            className={cx('icon-btn', 'ws-settings', settingsOn && 'ws-settings-on')}
            aria-label={t('wsSettings.title')}
            aria-pressed={settingsOn}
            title={settingsOn ? t('wsSettings.close') : t('wsSettings.title')}
            onClick={go.workspaceSettings}
          >
            <Icon name="sliders" />
          </button>
        )}
        {workspace && (
          <span className="ws-relay" title={workspace.online ? t('sidebar.relayOnlineHint') : t('sidebar.relayOfflineHint')}>
            <OnlineGlyph online={workspace.online} />
            <span>{workspace.online ? t('sidebar.relayOnline') : t('sidebar.relayOffline')}</span>
          </span>
        )}
      </div>
      <button
        type="button"
        className="btn btn-primary sidebar-new"
        onClick={() => ui.set((s) => ({ ...s, newSession: { open: true, machine: null } }))}
        disabled={!workspace}
      >
        <Icon name="plus" />
        <span>{t('session.new')}</span>
      </button>
      <div className="tree" onKeyDown={onKeyDown}>
        {members.map((member) => (
          <MemberNode key={member.user_id} member={member} thisMachine={status?.machine_id ?? null} members={members} />
        ))}
      </div>
      {status && (
        <footer className="sidebar-foot">
          <Icon name="laptop" size={14} />
          <span className="sidebar-foot-name">{browser ? t('web.thisBrowser') : thisMachineName(members, status.machine_name)}</span>
          {machine !== null && <span className="sidebar-foot-other">{t('computers.footOther')}</span>}
          <span className="sidebar-foot-account">{status.account ? status.account.name : t('sidebar.notLoggedIn')}</span>
        </footer>
      )}
    </nav>
  );
}

function MemberNode({ member, thisMachine, members }: { member: MemberView; thisMachine: string | null; members: readonly MemberView[] }) {
  const t = useT();
  // A person at the hosted page: their browsers run nothing, one line says that they are there.
  const browsers = member.machines.filter((machine) => machine.browser);
  return (
    <section className="tree-member" aria-label={member.name}>
      <h3 className="tree-member-name">
        <span className={cx('chip', 'member-chip', hueClass(member.user_id))} aria-hidden="true">
          {initialOf(member.name)}
        </span>
        <span>{member.name}</span>
        {member.you && <span className="muted">{t('sidebar.you')}</span>}
        {member.role === 'owner' && <Badge tone="accent">{t('sidebar.owner')}</Badge>}
      </h3>
      <ul className="tree-machines">
        {member.machines
          .filter((machine) => !machine.browser)
          .map((machine) => (
            <MachineNode key={machine.machine_id} machine={machine} thisMachine={thisMachine} members={members} />
          ))}
        {browsers.length > 0 && (
          <li className="tree-machine">
            <div className="tree-machine-row">
              <OnlineGlyph online={browsers.some((b) => b.online)} />
              <span className="muted">{t('sidebar.browser')}</span>
            </div>
          </li>
        )}
      </ul>
    </section>
  );
}

function MachineNode({ machine, thisMachine, members }: { machine: MachineView; thisMachine: string | null; members: readonly MemberView[] }) {
  const { model, ui, machine: viewed } = useApp();
  const t = useT();
  const sessions = useStore(model.sessions, (all) => all[machine.machine_id]);
  const error = useStore(model.sessionErrors, (all) => all[machine.machine_id]);
  const selected = useStore(ui, (s) => s.selected);
  const mayStart = machine.online && roleOn(members, thisMachine, machine.machine_id) === 'agent';
  const list = sessions ?? [];
  return (
    <li className={cx('tree-machine', !machine.online && 'tree-machine-offline')}>
      <div className="tree-machine-row">
        <OnlineGlyph online={machine.online} />
        <span className="tree-machine-name">{machine.name}</span>
        {/* "This computer" is the one the app runs on: not the other computer of the account the window shows. */}
        {machine.this_machine && viewed === null && <span className="muted">{t('sidebar.thisMachine')}</span>}
        {mayStart && (
          <IconButton
            icon="plus"
            className="tree-add"
            label={t('sidebar.newOn', { machine: machine.name })}
            onClick={() => ui.set((s) => ({ ...s, newSession: { open: true, machine: machine.machine_id } }))}
          />
        )}
      </div>
      <ul className="tree-sessions">
        {list.map((session) => (
          <SessionNode key={session.id} session={session} selected={selected?.session === session.id} />
        ))}
        {list.length === 0 && (
          <li className="tree-note" title={machine.online && error ? error : undefined}>
            {!machine.online ? t('sidebar.machineOffline') : error ? t(listErrorKey(error)) : sessions ? t('sidebar.noSessions') : t('common.loading')}
          </li>
        )}
      </ul>
    </li>
  );
}

/** A failed session.list in words (the code stays in the tooltip). */
export function listErrorKey(code: string): Key {
  if (code === 'unavailable' || code === 'timeout') return 'sidebar.cannotReach';
  if (code === 'forbidden') return 'sidebar.listForbidden';
  return 'sidebar.cannotList';
}

function SessionNode({ session, selected }: { session: SessionInfo; selected: boolean }) {
  const { ui } = useApp();
  const t = useT();
  const open = (beside: boolean): void => ui.set((s) => openSession(s, { machine: session.machine, session: session.id }, { beside }));
  const agent = sessionAgent(session);
  return (
    <li className={cx('tree-session-row', selected && 'tree-selected', `tree-${session.status}`)}>
      <button
        type="button"
        className="tree-session"
        aria-current={selected ? 'true' : undefined}
        onClick={(event) => open(event.shiftKey)}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && event.shiftKey) {
            event.preventDefault();
            open(true);
          }
        }}
        title={session.title ?? undefined}
      >
        <StatusGlyph status={session.status} />
        <span className="tree-session-name">{session.name}</span>
        {session.kind === 'shell' ? <span className="tree-kind tree-kind-shell">{t('session.kindShellShort')}</span> : null}
        {/* Claude Code is the agent of most sessions: only the others are tagged. */}
        {agent && agent !== 'claude' ? (
          <span className={cx('tree-kind', `tree-kind-${agent}`)} title={AGENT_NAME[agent]}>
            {AGENT_COMMAND[agent]}
          </span>
        ) : null}
        {session.external ? (
          <span className="tree-kind tree-kind-own" title={t('session.kindOwnHint')}>
            {t('session.kindOwnShort')}
          </span>
        ) : null}
        <span className="tree-session-folder">{session.folder}</span>
      </button>
      <IconButton icon="split" className="tree-beside" label={t('sidebar.openBeside', { name: session.name })} onClick={() => open(true)} tabIndex={-1} />
      <SessionCloseButton session={session} look="row" />
    </li>
  );
}
