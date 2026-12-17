// Settings: grants per member on this machine, invites, joining by link, the account and the app's version, language
// and look.
import { useCallback, useEffect, useRef, useState } from 'react';
import { isInviteLink, thisMachineName } from '../../api/adapters.ts';
import { AGENT_NAME, agentsOf, hasAgents } from '../../api/agents.ts';
import type { AgentKind, Grant, InviteCreateResult, InviteView, LoginStartResult, MachineView, MemberView } from '../../api/generated/index.ts';
import { API_SHARED, INVITE_MAX_DAYS, INVITE_MAX_USES } from '../../api/generated/limits.ts';
import { openUrl } from '../../api/open-url.ts';
import { explainError } from '../../api/refusals.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp, useWeb } from '../../app/context.tsx';
import { SHORTCUTS, shortcutText } from '../../app/shortcuts.ts';
import { setLocaleChoice, useT, localeChoice, type LocaleChoice } from '../../i18n/i18n.ts';
import { olderDaemon } from '../../state/model.ts';
import { notify } from '../../state/notices.ts';
import { setThemeChoice, themeChoice, type ThemeChoice } from '../../state/prefs.ts';
import { createStore, useStore } from '../../state/store.ts';
import { examplePath, formatTime } from '../../ui/format.ts';
import { Icon } from '../../ui/icons.tsx';
import { confirmAction } from '../../ui/confirm.tsx';
import { Badge, Button, Field, IconButton, OnlineGlyph, Select, TextArea, TextInput, cx } from '../../ui/kit.tsx';
import { DefaultGrantForm, GrantsForm } from './GrantsForm.tsx';
import { CodeSection } from './CodeSection.tsx';
import { ComputersSection } from './ComputersSection.tsx';
import { UpdateSection } from './UpdateSection.tsx';
import { RemoveWorkspaceSection } from './RemoveWorkspace.tsx';

export type SettingsTab = 'workspace' | 'grants' | 'invites' | 'join' | 'computers' | 'account' | 'preferences';
export const settingsTab = createStore<SettingsTab>('grants');
/** An invite link handed to the app (smurg:// link), waiting in the join form. */
export const pendingInvite = createStore<string | null>(null);

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** `noWorkspace`: this computer is in no workspace yet: only the account, joining one, and the language and look. */
export function Settings({ noWorkspace = false }: { noWorkspace?: boolean }) {
  const t = useT();
  const chosen = useStore(settingsTab);
  const all: { id: SettingsTab; label: string; needsWorkspace: boolean }[] = [
    { id: 'workspace', label: t('settings.tabWorkspace'), needsWorkspace: true },
    { id: 'grants', label: t('settings.tabGrants'), needsWorkspace: true },
    { id: 'invites', label: t('settings.tabInvites'), needsWorkspace: true },
    { id: 'join', label: t('settings.tabJoin'), needsWorkspace: false },
    { id: 'computers', label: t('settings.tabComputers'), needsWorkspace: false },
    { id: 'account', label: t('settings.tabAccount'), needsWorkspace: false },
    { id: 'preferences', label: t('settings.tabPreferences'), needsWorkspace: false },
  ];
  const { web, browser } = useWeb();
  // A browser gives nobody anything, invites nobody and has no folders: its workspace is only there to leave. The
  // hosted page joins from its home page.
  const tabs = all.filter((item) => (browser ? (item.id === 'workspace' ? !noWorkspace : item.id === 'computers' || item.id === 'account' || item.id === 'preferences') : item.id !== 'workspace' && !(web && item.id === 'join') && !(noWorkspace && item.needsWorkspace)));
  const tab = tabs.some((item) => item.id === chosen) ? chosen : 'account';
  return (
    <div className="settings">
      <nav className="settings-nav" aria-label={t('settings.title')}>
        <h2>{t('settings.title')}</h2>
        <ul>
          {tabs.map((item) => (
            <li key={item.id}>
              <button type="button" className={cx('settings-tab', tab === item.id && 'settings-tab-on')} aria-current={tab === item.id ? 'page' : undefined} onClick={() => settingsTab.set(item.id)}>
                {item.label}
              </button>
            </li>
          ))}
        </ul>
        {noWorkspace && !web && <p className="field-hint settings-nav-note">{t('settings.noWorkspaceNote')}</p>}
      </nav>
      <div className="settings-body">
        {tab === 'workspace' && <LeaveSection />}
        {tab === 'grants' && <GrantsSection />}
        {tab === 'invites' && (
          <>
            <CodeSection />
            <InvitesSection />
          </>
        )}
        {tab === 'join' && <JoinSection />}
        {tab === 'computers' && <ComputersSection />}
        {tab === 'account' && (
          <>
            <AccountSection />
            <UpdateSection />
          </>
        )}
        {tab === 'preferences' && <PreferencesSection />}
      </div>
    </div>
  );
}

/** The workspace this browser is in: its name, and leaving it. */
function LeaveSection() {
  const { model } = useApp();
  const workspaceId = useStore(model.workspaceId);
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspaceId) ?? null);
  if (!workspace) return null;
  return (
    <section>
      <h3 className="section-title">{workspace.name}</h3>
      <RemoveWorkspaceSection workspace={workspace} />
    </section>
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
      {workspace && <RemoveWorkspaceSection workspace={workspace} />}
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
          {invite.app_link && (
            <>
              <p className="field-label">{t('invite.appLinkLabel')}</p>
              <div className="copy-row">
                <code className="copy-text">{invite.app_link}</code>
                <IconButton
                  icon="copy"
                  label={t('invite.copyAppLink')}
                  onClick={() => void copyText(invite.app_link ?? '').then((ok) => notify(ok ? t('common.copied') : t('common.copyFailed'), ok ? 'info' : 'error'))}
                />
              </div>
            </>
          )}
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

export function JoinSection({ onJoined }: { onJoined?: () => void }) {
  const { model, machine } = useApp();
  const t = useT();
  const shownName = useStore(model.status, (s) => s?.machine_name ?? '');
  const pending = useStore(pendingInvite);
  const [link, setLink] = useState(pending ?? '');
  const [folder, setFolder] = useState('');
  const [machineName, setMachineName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Seconds since the join started: a machine for an account that is already a member waits for the owner's approval
  // (the daemon asks again every 10 s, up to about 100 s), and the form says so instead of looking frozen.
  const [elapsed, setElapsed] = useState(0);
  useEffect(() => {
    if (!busy) return;
    const started = Date.now();
    setElapsed(0);
    const timer = setInterval(() => setElapsed(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, [busy]);
  if (pending && pending !== link && link === '') setLink(pending);
  const linkOk = isInviteLink(link);
  const folderOk = folder.startsWith('/') || /^[A-Za-z]:[\\/]/.test(folder);
  const join = async (): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      await model.transport.request('join', { link: link.trim(), folder: folder.trim(), ...(machineName.trim() ? { machine_name: machineName.trim() } : {}) });
      pendingInvite.set(null);
      notify(t('join.done'));
      await model.reload();
      onJoined?.();
    } catch (err) {
      setError(explainError(err));
    } finally {
      setBusy(false);
    }
  };
  // A first attempt answers within a few seconds; past that the owner's machine has said "pending".
  const waitingApproval = busy && elapsed >= 4;
  return (
    <section aria-labelledby="join-title">
      <h3 id="join-title" className="section-title">
        {t('join.title')}
      </h3>
      <p className="section-lead">{t('join.lead')}</p>
      {machine !== null && <p className="callout">{t('join.folderOn', { name: shownName })}</p>}
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (linkOk && folderOk) void join();
        }}
      >
        <Field label={t('join.link')} hint={t('join.linkHint')} error={link && !linkOk ? t('join.linkInvalid') : null}>
          {(id, d) => <TextArea id={id} aria-describedby={d} rows={2} value={link} onChange={(e) => setLink(e.target.value)} spellCheck={false} />}
        </Field>
        <Field label={t('join.folder')} hint={t('join.folderHint', { example: examplePath() })} error={folder && !folderOk ? t('join.folderInvalid') : null}>
          {(id, d) => <TextInput id={id} aria-describedby={d} value={folder} onChange={(e) => setFolder(e.target.value)} />}
        </Field>
        <Field label={t('join.machineName')} hint={t('join.machineNameHint')}>
          {(id, d) => <TextInput id={id} aria-describedby={d} value={machineName} onChange={(e) => setMachineName(e.target.value)} />}
        </Field>
        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
        {busy && (
          <div className="join-progress" role="status" aria-live="polite">
            <p className="field-label">{waitingApproval ? t('join.waitingApproval', { seconds: elapsed }) : t('join.trying', { seconds: elapsed })}</p>
            <p className="field-hint">{t('join.waitingHint')}</p>
          </div>
        )}
        <div>
          <Button variant="primary" type="submit" disabled={!linkOk || !folderOk || busy}>
            {busy ? t('join.joining') : t('join.submit')}
          </Button>
        </div>
      </form>
    </section>
  );
}

/** The account of THIS computer (the local model), whichever computer the window shows. */
export function AccountSection() {
  const { local: model } = useApp();
  const t = useT();
  const status = useStore(model.status);
  const members = useStore(model.roster, (r) => r.members);
  const [login, setLogin] = useState<LoginStartResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dev, setDev] = useState({ relay: 'http://127.0.0.1:8787', name: '', email: '' });
  const account = status?.account ?? null;

  // The login in progress: Cancel (or a new attempt) makes an older one's answer count for nothing, and tells the
  // daemon to give it up (login.cancel), so that confirming the old code in the browser later logs nobody in.
  const attempt = useRef(0);
  const start = async (): Promise<void> => {
    const mine = ++attempt.current;
    setError(null);
    try {
      const started = await model.transport.request('login.start', {});
      if (mine !== attempt.current) return;
      setLogin(started);
      await model.transport.request('login.wait', { timeout_secs: started.expires_in });
      if (mine !== attempt.current) return;
      setLogin(null);
      await model.reload();
    } catch (err) {
      if (mine !== attempt.current) return;
      setLogin(null);
      setError(toTransportError(err).message);
    }
  };
  const cancel = (): void => {
    attempt.current++;
    setLogin(null);
    setError(null);
    model.transport.request('login.cancel', {}).catch((err: unknown) => setError(toTransportError(err).message));
  };
  const open = (url: string): void => {
    openUrl(url).catch((err: unknown) => notify(t('account.openFailed', { message: err instanceof Error ? err.message : String(err) }), 'error'));
  };

  return (
    <section aria-labelledby="account-title">
      <h3 id="account-title" className="section-title">
        {t('account.title')}
      </h3>
      {status && (
        <dl className="facts">
          <dt>{t('account.machine')}</dt>
          <dd>
            {thisMachineName(members, status.machine_name)} <span className="mono muted">{status.machine_id.slice(0, 12)}…</span>
          </dd>
          <dt>{t('account.version')}</dt>
          <dd>{status.version}</dd>
        </dl>
      )}
      {account ? (
        <>
          <dl className="facts">
            <dt>{t('account.name')}</dt>
            <dd>{account.name}</dd>
            <dt>{t('account.email')}</dt>
            <dd>{account.email}</dd>
            <dt>{t('account.relay')}</dt>
            <dd className="mono">{account.relay}</dd>
          </dl>
          <Button
            onClick={() =>
              void model.transport
                .request('login.logout', {})
                .then(() => model.reload())
                .catch((e: unknown) => notify(toTransportError(e).message, 'error'))
            }
          >
            {t('account.logout')}
          </Button>
        </>
      ) : (
        <>
          <p className="section-lead">{t('account.loggedOutLead')}</p>
          {login ? (
            <div className="login-code" role="status">
              <p>{t('account.codeLead')}</p>
              <div className="copy-row">
                <code className="copy-text">{login.verification_uri}</code>
              </div>
              <div className="card-actions">
                <Button variant="primary" size="sm" icon="link" onClick={() => open(login.verification_uri)}>
                  {t('account.openBrowser')}
                </Button>
                <Button size="sm" icon="copy" onClick={() => void copyText(login.verification_uri).then((ok) => notify(ok ? t('common.copied') : t('common.copyFailed'), ok ? 'info' : 'error'))}>
                  {t('account.copyAddress')}
                </Button>
              </div>
              <p>{t('account.codeCheck')}</p>
              <p className="login-code-value">{login.user_code}</p>
              <p className="field-hint">{t('account.waiting')}</p>
              <div>
                <Button variant="ghost" size="sm" onClick={cancel}>
                  {t('common.cancel')}
                </Button>
              </div>
            </div>
          ) : (
            <Button variant="primary" onClick={() => void start()}>
              {t('account.login')}
            </Button>
          )}
          <details className="dev-login">
            <summary>{t('account.devTitle')}</summary>
            <p className="field-hint">{t('account.devLead')}</p>
            <form
              className="form"
              onSubmit={(e) => {
                e.preventDefault();
                void model.transport
                  .request('login.dev', { relay: dev.relay, name: dev.name, email: dev.email })
                  .then(() => model.reload())
                  .catch((err: unknown) => setError(toTransportError(err).message));
              }}
            >
              <Field label={t('account.relay')}>{(id) => <TextInput id={id} value={dev.relay} onChange={(e) => setDev({ ...dev, relay: e.target.value })} />}</Field>
              <Field label={t('account.name')}>{(id) => <TextInput id={id} value={dev.name} onChange={(e) => setDev({ ...dev, name: e.target.value })} />}</Field>
              <Field label={t('account.email')}>{(id) => <TextInput id={id} type="email" value={dev.email} onChange={(e) => setDev({ ...dev, email: e.target.value })} />}</Field>
              <div>
                <Button type="submit" disabled={!dev.name || !dev.email}>
                  {t('account.devSubmit')}
                </Button>
              </div>
            </form>
          </details>
        </>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}

function PreferencesSection() {
  const t = useT();
  const lang = useStore(localeChoice);
  const look = useStore(themeChoice);
  return (
    <section aria-labelledby="prefs-title">
      <h3 id="prefs-title" className="section-title">
        {t('prefs.title')}
      </h3>
      <div className="form">
        <Field label={t('prefs.language')} hint={t('prefs.languageHint')}>
          {(id, d) => (
            <Select id={id} aria-describedby={d} value={lang} onChange={(e) => setLocaleChoice(e.target.value as LocaleChoice)}>
              <option value="system">{t('prefs.followSystem')}</option>
              <option value="en">English</option>
              <option value="zh-TW">繁體中文</option>
            </Select>
          )}
        </Field>
        <Field label={t('prefs.theme')}>
          {(id) => (
            <Select id={id} value={look} onChange={(e) => setThemeChoice(e.target.value as ThemeChoice)}>
              <option value="system">{t('prefs.followSystem')}</option>
              <option value="light">{t('prefs.light')}</option>
              <option value="dark">{t('prefs.dark')}</option>
            </Select>
          )}
        </Field>
      </div>
      <h3 className="section-title">{t('prefs.shortcuts')}</h3>
      <table className="shortcuts">
        <tbody>
          {SHORTCUTS.map((s) => (
            <tr key={s.id}>
              <td>{t(s.label)}</td>
              <td>
                <kbd className="kbd">{shortcutText(s.code)}</kbd>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}
