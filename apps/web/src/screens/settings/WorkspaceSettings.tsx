// The settings of one workspace, shown beside its sidebar: what teammates may do on this computer (grants) and this
// computer's switches for its agents, the workspace's code and invites, and taking the workspace off this computer
// (or, for a browser, leaving it). The person's own settings are in Settings.tsx.
import { useCallback, useEffect, useState } from 'react';
import { thisMachineName } from '../../api/adapters.ts';
import { AGENT_NAME, agentsOf, hasAgents } from '../../api/agents.ts';
import type { AgentKind, Grant, InviteCreateResult, InviteView, MachineView, MemberView, WorkspaceInfo } from '../../api/generated/index.ts';
import { API_SHARED, INVITE_MAX_DAYS, INVITE_MAX_USES } from '../../api/generated/limits.ts';
import { explainError } from '../../api/refusals.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp, useWeb } from '../../app/context.tsx';
import { useNavigation } from '../../app/navigation.ts';
import { useT } from '../../i18n/i18n.ts';
import { olderDaemon } from '../../state/model.ts';
import { notify } from '../../state/notices.ts';
import { createStore, useStore } from '../../state/store.ts';
import { formatTime } from '../../ui/format.ts';
import { hueClass, initialOf } from '../../ui/hue.ts';
import { Icon } from '../../ui/icons.tsx';
import { beforeInvite } from '../../web/plan/actions.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { Badge, Button, Field, IconButton, OnlineGlyph, Select, TextInput, cx } from '../../ui/kit.tsx';
import { DefaultGrantForm, GrantsForm } from './GrantsForm.tsx';
import { CodeSection } from './CodeSection.tsx';
import { RemoveWorkspaceSection } from './RemoveWorkspace.tsx';
import { copyText } from './Settings.tsx';
import { DeleteWorkspaceDialog } from '../../web/DeleteWorkspace.tsx';
import { homeWorkspaces } from '../../web/workspaces.ts';

export type WorkspaceTab = 'grants' | 'invites' | 'workspace';
export const workspaceTab = createStore<WorkspaceTab>('grants');

export function WorkspaceSettings() {
  const { model } = useApp();
  const t = useT();
  const chosen = useStore(workspaceTab);
  const { browser } = useWeb();
  const workspaceId = useStore(model.workspaceId);
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspaceId) ?? null);
  const all: { id: WorkspaceTab; label: string }[] = [
    { id: 'grants', label: t('settings.tabGrants') },
    { id: 'invites', label: t('settings.tabInvites') },
    { id: 'workspace', label: t('settings.tabWorkspace') },
  ];
  // A browser gives nobody anything, invites nobody and has no folders: its workspace is only there to leave.
  const tabs = all.filter((item) => !browser || item.id === 'workspace');
  const tab = tabs.some((item) => item.id === chosen) ? chosen : (tabs[0]?.id ?? 'workspace');
  return (
    <div className="settings">
      <nav className="settings-nav" aria-label={t('wsSettings.title')}>
        <p className="settings-kicker">{t('wsSettings.title')}</p>
        <h2 className="settings-ws" title={workspace?.name}>
          {workspace && (
            <span className={cx('chip', 'ws-chip', hueClass(workspace.id))} aria-hidden="true">
              {initialOf(workspace.name)}
            </span>
          )}
          <span>{workspace?.name ?? ''}</span>
        </h2>
        <ul>
          {tabs.map((item) => (
            <li key={item.id}>
              <button type="button" className={cx('settings-tab', tab === item.id && 'settings-tab-on')} aria-current={tab === item.id ? 'page' : undefined} onClick={() => workspaceTab.set(item.id)}>
                {item.label}
              </button>
            </li>
          ))}
        </ul>
      </nav>
      <div className="settings-body">
        {tab === 'workspace' && <AboutSection />}
        {tab === 'grants' && <GrantsSection />}
        {tab === 'invites' && (
          <>
            <CodeSection />
            <InvitesSection />
          </>
        )}
      </div>
    </div>
  );
}

/** The workspace itself: what it is on this computer, and taking it off (a browser: leaving it). */
function AboutSection() {
  const { model } = useApp();
  const t = useT();
  const { browser } = useWeb();
  const workspaceId = useStore(model.workspaceId);
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspaceId) ?? null);
  if (!workspace) return null;
  const copy = (): void => void copyText(workspace.id).then((ok) => notify(ok ? t('common.copied') : t('common.copyFailed'), ok ? 'info' : 'error'));
  return (
    <section aria-labelledby="ws-about-title">
      <h3 id="ws-about-title" className="section-title">
        {workspace.name}
      </h3>
      <dl className="facts">
        {!browser && (
          <>
            <dt>{t('wsSettings.folder')}</dt>
            <dd className="mono">{workspace.folder}</dd>
          </>
        )}
        <dt>{t('wsSettings.role')}</dt>
        <dd>{workspace.owner ? t('wsSettings.roleOwner') : t('wsSettings.roleMember')}</dd>
        {typeof workspace.members === 'number' && (
          <>
            <dt>{t('wsSettings.members')}</dt>
            <dd>{workspace.members}</dd>
          </>
        )}
        <dt>{t('wsSettings.id')}</dt>
        <dd className="facts-copy">
          <span className="mono">{workspace.id}</span>
          <IconButton icon="copy" label={t('wsSettings.copyId')} onClick={copy} />
        </dd>
      </dl>
      <EndSection workspace={workspace} />
    </section>
  );
}

/**
 * The end of the page: deleting the workspace (leaving it, when it is another person's). A computer that is in it
 * beside others of the account can also be taken out alone. Without the hosted page's home around it (development),
 * and in a browser that is in it by itself, only this machine is taken out.
 */
function EndSection({ workspace }: { workspace: WorkspaceInfo }) {
  const { local, model } = useApp();
  const t = useT();
  const nav = useNavigation();
  const { web, browser } = useWeb();
  const [open, setOpen] = useState(false);
  const status = useStore(local.status);
  const mine = useStore(model.roster, (r) => r.members.some((m) => m.you && m.role === 'owner'));
  const entry = homeWorkspaces(status).find((w) => w.id === workspace.id);
  if (!web || browser || !entry) return <RemoveWorkspaceSection workspace={workspace} />;
  const words = mine ? t('deleteWs.button') : t('removeWs.leave');
  return (
    <>
      {!workspace.owner && entry.routes.length > 1 && <RemoveWorkspaceSection workspace={workspace} />}
      <section className="remove-box" aria-labelledby="delete-ws-title">
        <h4 id="delete-ws-title" className="field-label">
          {words}
        </h4>
        <p className="field-hint">{t(mine ? 'deleteWs.hint' : 'deleteWs.hintLeave')}</p>
        <Button variant="danger" size="sm" icon="trash" onClick={() => setOpen(true)}>
          {words}
        </Button>
        {open && <DeleteWorkspaceDialog workspace={entry} onClose={() => setOpen(false)} onDone={() => nav.home()} />}
      </section>
    </>
  );
}

/** The key of the "Everyone else in the workspace" row among the member rows (no account id looks like it). */
const DEFAULT_ROW = 'default';

function GrantsSection() {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const defaultGrant = useStore(model.roster, (r) => r.defaultGrant);
  // A daemon of an older smurg has no default grant and no switches: none is shown, and nothing is guessed.
  const older = useStore(model.status, olderDaemon);
  const machineName = thisMachineName(members, useStore(model.status, (s) => s?.machine_name ?? ''));
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === model.workspaceId.get()) ?? null);
  const isOwner = workspace?.owner ?? false;
  const me = members.find((m) => m.you) ?? null;
  const others = members.filter((m) => !m.you);
  const otherOwnMachines = me ? me.machines.filter((m) => !m.this_machine) : [];
  const [open, setOpen] = useState<string | null>(others[0]?.user_id ?? null);
  const roleBadge = (grant: Grant) => (
    <Badge tone={grant.role === 'agent' ? 'warn' : 'neutral'}>{grant.role === 'viewer' ? t('grant.roleViewer') : grant.role === 'editor' ? t('grant.roleEditor') : t('grant.roleAgent')}</Badge>
  );
  const mailBadge = (grant: Grant) => <Badge>{grant.mail === 'ask' ? t('grant.mailAsk') : t('grant.mailAllow')}</Badge>;
  const defaultOpen = open === DEFAULT_ROW;
  return (
    <section aria-labelledby="grants-title">
      <h3 id="grants-title" className="section-title">
        {t('settings.grantsTitle', { machine: machineName })}
      </h3>
      <p className="section-lead">{t('settings.grantsLead', { machine: machineName })}</p>
      {others.length === 0 && <p className="panel-note">{t('settings.grantsNobody')}</p>}
      {older && <p className="panel-note">{t('settings.olderDaemon')}</p>}
      <ul className="member-list">
        {!older && defaultGrant && (
          <li className={cx('member', defaultOpen && 'member-open')}>
            <button type="button" className="member-row" aria-expanded={defaultOpen} onClick={() => setOpen(defaultOpen ? null : DEFAULT_ROW)}>
              <Icon name={defaultOpen ? 'chevronDown' : 'chevronRight'} />
              <span className="member-name">{t('settings.defaultGrantTitle')}</span>
              <span className="member-machines" />
              {roleBadge(defaultGrant)}
              {mailBadge(defaultGrant)}
            </button>
            {defaultOpen && <p className="field-hint member-lead">{t('settings.defaultGrantLead', { machine: machineName })}</p>}
            {defaultOpen && <DefaultGrantForm machineName={machineName} />}
          </li>
        )}
        {others.map((member) => {
          const grant = member.grant ?? defaultGrant;
          const expanded = open === member.user_id;
          return (
            <li key={member.user_id} className={cx('member', expanded && 'member-open')}>
              <button type="button" className="member-row" aria-expanded={expanded} onClick={() => setOpen(expanded ? null : member.user_id)}>
                <Icon name={expanded ? 'chevronDown' : 'chevronRight'} />
                <span className="member-name">{member.name}</span>
                <span className="muted">{member.email}</span>
                <span className="member-machines">
                  {member.machines.map((m) => (
                    <span key={m.machine_id} className="member-machine">
                      <OnlineGlyph online={m.online} /> {m.name}
                    </span>
                  ))}
                </span>
                {!older && member.grant_is_default && <Badge>{t('grant.badgeDefault')}</Badge>}
                {grant && roleBadge(grant)}
                {grant && mailBadge(grant)}
              </button>
              {expanded && <GrantsForm member={member} machineName={machineName} older={older} />}
              {expanded && isOwner && <RemoveMember member={member} workspaceName={workspace?.name ?? ''} />}
            </li>
          );
        })}
      </ul>
      {!older && <AgentSwitches machineName={machineName} />}
      <RemovedMachines isOwner={isOwner} />
      {isOwner && otherOwnMachines.length > 0 && me && (
        <div className="remove-box">
          <h4 className="field-label">{t('remove.ownMachinesTitle')}</h4>
          <ul className="remove-machines">
            {otherOwnMachines.map((m) => (
              <li key={m.machine_id}>
                <OnlineGlyph online={m.online} /> {m.name} <RemoveMachineButton member={me} machine={m} workspaceName={workspace?.name ?? ''} />
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}

/**
 * This machine's switches for its agents (`settings.set`): self-registration, the plugin's approval of messages and,
 * from a daemon with other agents, the agent a session starts with when nobody picks one.
 */
function AgentSwitches({ machineName }: { machineName: string }) {
  const { model } = useApp();
  const t = useT();
  const autoRegister = useStore(model.status, (s) => s?.auto_register ?? true);
  const approveMessages = useStore(model.status, (s) => s?.approve_messages ?? true);
  const shareConversations = useStore(model.status, (s) => s?.share_conversations ?? true);
  const shares = useStore(model.status, (s) => (s?.api ?? 0) >= API_SHARED);
  const status = useStore(model.status);
  const [busy, setBusy] = useState(false);
  const change = async (params: { auto_register?: boolean; approve_messages?: boolean; share_conversations?: boolean; default_agent?: AgentKind; default_agent_auto?: boolean }): Promise<void> => {
    setBusy(true);
    try {
      await model.setSettings(params);
    } catch (error) {
      notify(t('settings.switchFailed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="remove-box" aria-labelledby="agent-switches-title">
      <h4 id="agent-switches-title" className="field-label">
        {t('settings.agentsTitle', { machine: machineName })}
      </h4>
      <SettingSwitch label={t('settings.autoRegisterLabel')} help={t('settings.autoRegisterHelp')} on={autoRegister} disabled={busy} onChange={(on) => void change({ auto_register: on })} />
      <SettingSwitch label={t('settings.approveMessagesLabel')} help={t('settings.approveMessagesHelp')} on={approveMessages} disabled={busy} onChange={(on) => void change({ approve_messages: on })} />
      {shares && (
        <SettingSwitch label={t('settings.shareConversationsLabel')} help={t('settings.shareConversationsHelp')} on={shareConversations} disabled={busy} onChange={(on) => void change({ share_conversations: on })} />
      )}
      {hasAgents(status) && (
        <Field label={t('settings.defaultAgentLabel')} hint={t('settings.defaultAgentHelp')}>
          {(id, describedBy) => {
            const set = status?.default_agent;
            const found = agentsOf(status);
            const choices = set && !found.includes(set) ? [...found, set] : found;
            return (
              <Select id={id} aria-describedby={describedBy} value={set ?? ''} disabled={busy} onChange={(e) => void change(e.target.value ? { default_agent: e.target.value as AgentKind } : { default_agent_auto: true })}>
                <option value="">{t('settings.defaultAgentAuto', { agent: AGENT_NAME[found[0] as AgentKind] })}</option>
                {choices.map((a) => (
                  <option key={a} value={a}>
                    {AGENT_NAME[a]}
                  </option>
                ))}
              </Select>
            );
          }}
        </Field>
      )}
    </section>
  );
}

/** One on/off setting: a switch with its label and a line of help. */
function SettingSwitch({ label, help, on, disabled, onChange }: { label: string; help: string; on: boolean; disabled: boolean; onChange: (on: boolean) => void }) {
  return (
    <div className="setting-switch">
      <label>
        <input type="checkbox" role="switch" checked={on} disabled={disabled} onChange={(e) => onChange(e.target.checked)} /> {label}
      </label>
      <p className="field-hint">{help}</p>
    </div>
  );
}

/** The owner's machine signs a roster without the member (all their machines) or without one machine. */
function RemoveMember({ member, workspaceName }: { member: MemberView; workspaceName: string }) {
  const { model } = useApp();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const remove = async (): Promise<void> => {
    const machines = member.machines.map((m) => m.name).join(', ');
    const yes = await confirmAction({
      title: t('remove.memberConfirm', { member: member.name, workspace: workspaceName }),
      body: machines ? t('remove.memberConfirmBody', { member: member.name, machines }) : t('remove.memberConfirmBodyNoMachines', { member: member.name }),
      confirm: t('remove.memberButton', { member: member.name }),
      danger: true,
    });
    if (!yes) return;
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      const result = await model.transport.request('member.remove', { ...(ws ? { workspace: ws } : {}), member: member.user_id });
      model.setRoster(result);
      const n = result.invites_revoked ?? 0;
      notify(n > 0 ? t('remove.memberDoneInvites', { member: member.name, n }) : t('remove.memberDone', { member: member.name }));
    } catch (error) {
      notify(t('remove.failed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="remove-box">
      {/* Also a member's only computer: removing it keeps the member (with no computer), removing the member does not. */}
      {member.machines.length > 0 && (
        <ul className="remove-machines">
          {member.machines.map((m) => (
            <li key={m.machine_id}>
              <OnlineGlyph online={m.online} /> {m.name} <RemoveMachineButton member={member} machine={m} workspaceName={workspaceName} />
            </li>
          ))}
        </ul>
      )}
      <Button variant="danger" size="sm" disabled={busy} onClick={() => void remove()}>
        {t('remove.member', { member: member.name })}
      </Button>
      <p className="field-hint">{t('remove.memberHint', { member: member.name })}</p>
    </div>
  );
}

function RemoveMachineButton({ member, machine, workspaceName }: { member: MemberView; machine: MachineView; workspaceName: string }) {
  const { model } = useApp();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const remove = async (): Promise<void> => {
    const yes = await confirmAction({
      title: t('remove.machineConfirm', { machine: machine.name, member: member.name, workspace: workspaceName }),
      body: t('remove.machineConfirmBody', { member: member.name }),
      confirm: t('remove.machineButton', { machine: machine.name }),
      danger: true,
    });
    if (!yes) return;
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      const result = await model.transport.request('machine.remove', { ...(ws ? { workspace: ws } : {}), machine: machine.machine_id });
      model.setRoster(result);
      notify(t('remove.machineDoneForgive', { machine: machine.name }));
    } catch (error) {
      notify(t('remove.failed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button variant="ghost" size="sm" disabled={busy} onClick={() => void remove()}>
      {t('remove.machine', { machine: machine.name })}
    </Button>
  );
}

/**
 * The machines the owner removed, as the signed roster remembers them (every machine of the workspace sees the list).
 * Only the owner's machine can forgive one (`machine.forgive`): a forgiven key may join again (with an invite, and
 * the owner's approval when its account is already a member).
 */
function RemovedMachines({ isOwner }: { isOwner: boolean }) {
  const { model } = useApp();
  const t = useT();
  const removed = useStore(model.roster, (r) => r.removed);
  const [busy, setBusy] = useState(false);
  if (removed.length === 0) return null;
  const forgive = async (machine: string, label: string): Promise<void> => {
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      model.setRoster(await model.transport.request('machine.forgive', { ...(ws ? { workspace: ws } : {}), machine }));
      notify(t('forgive.done', { machine: label }));
    } catch (error) {
      notify(t('forgive.failed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="remove-box" aria-labelledby="forgive-title">
      <h4 id="forgive-title" className="field-label">
        {t('forgive.title')}
      </h4>
      <p className="field-hint">{isOwner ? t('forgive.lead') : t('forgive.leadNotOwner')}</p>
      <ul className="forgive-list">
        {removed.map((m) => (
          <li key={m.machine_id}>
            {m.name} <span className="mono muted">{m.machine_id.slice(0, 12)}…</span>{' '}
            <span className="muted">{t('forgive.whose', { member: m.member_name || m.email || m.user_id, when: formatTime(m.removed_at) })}</span>{' '}
            {isOwner && (
              <Button size="sm" disabled={busy} onClick={() => void forgive(m.machine_id, m.name)}>
                {t('forgive.button', { machine: m.name })}
              </Button>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

function InvitesSection() {
  const { model } = useApp();
  const t = useT();
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === model.workspaceId.get()) ?? null);
  const [uses, setUses] = useState('1');
  const [days, setDays] = useState('7');
  const [invite, setInvite] = useState<InviteCreateResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [list, setList] = useState<readonly InviteView[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const isOwner = workspace?.owner ?? false;
  // A join uses an invite and changes the roster: the list is read again then (no event says an invite was used).
  const rosterVersion = useStore(model.roster, (r) => r.version);
  const loadList = useCallback(() => {
    if (!isOwner) return;
    const ws = model.workspaceId.get();
    model.transport
      .request('invite.list', ws ? { workspace: ws } : {})
      .then((r) => {
        setList(r.invites);
        setListError(null);
      })
      .catch((e: unknown) => setListError(toTransportError(e).message));
  }, [model, isOwner]);
  useEffect(loadList, [loadList, rosterVersion]);
  const revoke = async (view: InviteView): Promise<void> => {
    const yes = await confirmAction({ title: t('invite.revokeConfirm', { id: view.invite_id.slice(0, 8) }), body: t('invite.revokeConfirmBody'), confirm: t('invite.revoke'), danger: true });
    if (!yes) return;
    const ws = model.workspaceId.get();
    model.transport
      .request('invite.revoke', { ...(ws ? { workspace: ws } : {}), invite_id: view.invite_id })
      .then(() => {
        if (invite?.invite_id === view.invite_id) setInvite(null);
        notify(t('invite.revoked'));
        loadList();
      })
      .catch((e: unknown) => notify(toTransportError(e).message, 'error'));
  };
  // What the list says about the invite just made: how many joins are left, or that it is used up.
  const inviteHint = (made: InviteCreateResult): string => {
    const listed = list?.find((v) => v.invite_id === made.invite_id);
    if (listed?.spent) return t('invite.linkSpent');
    return t('invite.linkHint', { left: listed?.uses_left ?? made.uses, uses: made.uses, expires: formatTime(made.expires_at) });
  };
  const usesN = Number(uses);
  const daysN = Number(days);
  const valid = Number.isInteger(usesN) && usesN >= 1 && usesN <= INVITE_MAX_USES && Number.isInteger(daysN) && daysN >= 1 && daysN <= INVITE_MAX_DAYS;
  const create = async (): Promise<void> => {
    if (!(await beforeInvite())) return;
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      setInvite(await model.transport.request('invite.create', { ...(ws ? { workspace: ws } : {}), uses: usesN, days: daysN }));
      loadList();
    } catch (error) {
      notify(t('invite.failed', { message: toTransportError(error).message }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <section aria-labelledby="invites-title">
      <h3 id="invites-title" className="section-title">
        {t('invite.title')}
      </h3>
      <p className="section-lead">{t('invite.lead')}</p>
      {workspace && !workspace.owner && <p className="callout">{t('invite.notOwner')}</p>}
      <form
        className="form form-row"
        onSubmit={(e) => {
          e.preventDefault();
          if (valid) void create();
        }}
      >
        <Field label={t('invite.uses')} hint={t('invite.usesHint', { max: INVITE_MAX_USES })}>
          {(id, d) => <TextInput id={id} aria-describedby={d} inputMode="numeric" value={uses} onChange={(e) => setUses(e.target.value)} />}
        </Field>
        <Field label={t('invite.days')} hint={t('invite.daysHint', { max: INVITE_MAX_DAYS })}>
          {(id, d) => <TextInput id={id} aria-describedby={d} inputMode="numeric" value={days} onChange={(e) => setDays(e.target.value)} />}
        </Field>
        <Button variant="primary" type="submit" icon="link" disabled={!valid || busy || (workspace ? !workspace.owner : false)}>
          {t('invite.create')}
        </Button>
      </form>
      {invite && (
        <div className="invite-result" role="status">
          <p className="field-label">{t('invite.linkLabel')}</p>
          <div className="copy-row">
            <code className="copy-text">{invite.link}</code>
            <IconButton
              icon="copy"
              label={t('common.copy')}
              onClick={() => void copyText(invite.link).then((ok) => notify(ok ? t('common.copied') : t('common.copyFailed'), ok ? 'info' : 'error'))}
            />
          </div>
          <p className="field-hint">{inviteHint(invite)}</p>
        </div>
      )}
      {isOwner && (
        <section className="invite-list" aria-labelledby="invite-list-title">
          <h4 id="invite-list-title" className="field-label">
            {t('invite.listTitle')}
          </h4>
          {listError && <p className="panel-error">{listError}</p>}
          {list && list.length === 0 && <p className="panel-note">{t('invite.listEmpty')}</p>}
          {list && list.length > 0 && (
            <ul className="invites">
              {list.map((view) => (
                <li key={view.invite_id} className={cx('invite-row', view.spent && 'invite-spent')}>
                  <code className="mono">{view.invite_id.slice(0, 8)}</code>
                  <span>{view.spent ? t('invite.spent') : t('invite.usesLeft', { n: view.uses_left })}</span>
                  <span className="muted">{t('invite.expires', { when: formatTime(view.expires_at) })}</span>
                  <Button variant="ghost" size="sm" onClick={() => void revoke(view)}>
                    {t('invite.revoke')}
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </section>
  );
}

