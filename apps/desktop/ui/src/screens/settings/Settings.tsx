// Settings: grants per member on this machine, invites, joining by link, the account, language and look.
import { useCallback, useEffect, useState } from 'react';
import { isInviteLink } from '../../api/adapters.ts';
import type { InviteCreateResult, InviteView, LoginStartResult, MachineView, MemberView } from '../../api/generated/index.ts';
import { explainError } from '../../api/refusals.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp } from '../../app/context.tsx';
import { SHORTCUTS, shortcutText } from '../../app/shortcuts.ts';
import { setLocaleChoice, useT, localeChoice, type LocaleChoice } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { setThemeChoice, themeChoice, type ThemeChoice } from '../../state/prefs.ts';
import { createStore, useStore } from '../../state/store.ts';
import { formatTime } from '../../ui/format.ts';
import { Icon } from '../../ui/icons.tsx';
import { Badge, Button, Field, IconButton, OnlineGlyph, Select, TextArea, TextInput, cx } from '../../ui/kit.tsx';
import { GrantsForm } from './GrantsForm.tsx';

export type SettingsTab = 'grants' | 'invites' | 'join' | 'account' | 'preferences';
export const settingsTab = createStore<SettingsTab>('grants');
/** An invite link handed to the app (smurg:// link), waiting in the join form. */
export const pendingInvite = createStore<string | null>(null);
/**
 * Machines removed while the app runs (name and id), offered for `machine.forgive`. The daemon remembers every
 * removed key in the signed roster, but `members` does not list them, so a key removed before this run is forgiven
 * by typing its name or id.
 */
export const removedMachines = createStore<readonly { readonly id: string; readonly name: string }[]>([]);

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

export function Settings() {
  const t = useT();
  const tab = useStore(settingsTab);
  const tabs: { id: SettingsTab; label: string }[] = [
    { id: 'grants', label: t('settings.tabGrants') },
    { id: 'invites', label: t('settings.tabInvites') },
    { id: 'join', label: t('settings.tabJoin') },
    { id: 'account', label: t('settings.tabAccount') },
    { id: 'preferences', label: t('settings.tabPreferences') },
  ];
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
      </nav>
      <div className="settings-body">
        {tab === 'grants' && <GrantsSection />}
        {tab === 'invites' && <InvitesSection />}
        {tab === 'join' && <JoinSection />}
        {tab === 'account' && <AccountSection />}
        {tab === 'preferences' && <PreferencesSection />}
      </div>
    </div>
  );
}

function GrantsSection() {
  const { model } = useApp();
  const t = useT();
  const members = useStore(model.roster, (r) => r.members);
  const machineName = useStore(model.status, (s) => s?.machine_name ?? '');
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === model.workspaceId.get()) ?? null);
  const isOwner = workspace?.owner ?? false;
  const me = members.find((m) => m.you) ?? null;
  const others = members.filter((m) => !m.you);
  const otherOwnMachines = me ? me.machines.filter((m) => !m.this_machine) : [];
  const [open, setOpen] = useState<string | null>(others[0]?.user_id ?? null);
  return (
    <section aria-labelledby="grants-title">
      <h3 id="grants-title" className="section-title">
        {t('settings.grantsTitle', { machine: machineName })}
      </h3>
      <p className="section-lead">{t('settings.grantsLead', { machine: machineName })}</p>
      {others.length === 0 && <p className="panel-note">{t('settings.grantsNobody')}</p>}
      <ul className="member-list">
        {others.map((member) => {
          const grant = member.grant ?? { role: 'viewer', mail: 'ask' };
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
                <Badge tone={grant.role === 'agent' ? 'warn' : 'neutral'}>{grant.role === 'viewer' ? t('grant.roleViewer') : grant.role === 'editor' ? t('grant.roleEditor') : t('grant.roleAgent')}</Badge>
                <Badge>{grant.mail === 'ask' ? t('grant.mailAsk') : t('grant.mailAllow')}</Badge>
              </button>
              {expanded && <GrantsForm member={member} machineName={machineName} />}
              {expanded && isOwner && <RemoveMember member={member} workspaceName={workspace?.name ?? ''} />}
            </li>
          );
        })}
      </ul>
      {isOwner && <ForgiveMachines />}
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

/** The owner's machine signs a roster without the member (all their machines) or without one machine. */
function RemoveMember({ member, workspaceName }: { member: MemberView; workspaceName: string }) {
  const { model } = useApp();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const remove = async (): Promise<void> => {
    const machines = member.machines.map((m) => m.name).join(', ') || t('remove.noMachines');
    if (!window.confirm(t('remove.memberConfirm', { member: member.name, workspace: workspaceName, machines }))) return;
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      const result = await model.transport.request('member.remove', { ...(ws ? { workspace: ws } : {}), member: member.user_id });
      model.roster.set({ version: result.roster_version, members: result.members });
      removedMachines.set((all) => [...all.filter((x) => !member.machines.some((m) => m.machine_id === x.id)), ...member.machines.map((m) => ({ id: m.machine_id, name: m.name }))]);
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
      {member.machines.length > 1 && (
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
    if (!window.confirm(t('remove.machineConfirm', { machine: machine.name, member: member.name, workspace: workspaceName }))) return;
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      const result = await model.transport.request('machine.remove', { ...(ws ? { workspace: ws } : {}), machine: machine.machine_id });
      model.roster.set({ version: result.roster_version, members: result.members });
      removedMachines.set((all) => [...all.filter((x) => x.id !== machine.machine_id), { id: machine.machine_id, name: machine.name }]);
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

/** `machine.forgive`: a removed machine key may join again (with an invite, and the owner's approval). */
function ForgiveMachines() {
  const { model } = useApp();
  const t = useT();
  const removed = useStore(removedMachines);
  const [typed, setTyped] = useState('');
  const [busy, setBusy] = useState(false);
  const forgive = async (machine: string, label: string): Promise<void> => {
    setBusy(true);
    try {
      const ws = model.workspaceId.get();
      const result = await model.transport.request('machine.forgive', { ...(ws ? { workspace: ws } : {}), machine });
      model.roster.set({ version: result.roster_version, members: result.members });
      removedMachines.set((all) => all.filter((x) => x.id !== machine && x.name !== machine));
      setTyped('');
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
      <p className="field-hint">{t('forgive.lead')}</p>
      {removed.length > 0 && (
        <ul className="forgive-list">
          {removed.map((m) => (
            <li key={m.id}>
              {m.name} <span className="mono muted">{m.id.slice(0, 12)}…</span>{' '}
              <Button size="sm" disabled={busy} onClick={() => void forgive(m.id, m.name)}>
                {t('forgive.button', { machine: m.name })}
              </Button>
            </li>
          ))}
        </ul>
      )}
      <form
        className="form form-row"
        onSubmit={(e) => {
          e.preventDefault();
          if (typed.trim()) void forgive(typed.trim(), typed.trim());
        }}
      >
        <Field label={t('forgive.machine')} hint={t('forgive.gap')}>
          {(id, d) => <TextInput id={id} aria-describedby={d} value={typed} onChange={(e) => setTyped(e.target.value)} spellCheck={false} />}
        </Field>
        <Button type="submit" disabled={busy || !typed.trim()}>
          {t('forgive.submit')}
        </Button>
      </form>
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
  useEffect(loadList, [loadList]);
  const revoke = (view: InviteView): void => {
    if (!window.confirm(t('invite.revokeConfirm', { id: view.invite_id.slice(0, 8) }))) return;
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
  const usesN = Number(uses);
  const daysN = Number(days);
  const valid = Number.isInteger(usesN) && usesN >= 1 && usesN <= 100 && Number.isInteger(daysN) && daysN >= 1 && daysN <= 30;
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
        <Field label={t('invite.uses')} hint={t('invite.usesHint')}>
          {(id, d) => <TextInput id={id} aria-describedby={d} inputMode="numeric" value={uses} onChange={(e) => setUses(e.target.value)} />}
        </Field>
        <Field label={t('invite.days')} hint={t('invite.daysHint')}>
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
          <p className="field-hint">{t('invite.linkHint', { uses: invite.uses, expires: formatTime(invite.expires_at) })}</p>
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
                  <Button variant="ghost" size="sm" onClick={() => revoke(view)}>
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
  const { model } = useApp();
  const t = useT();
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
        <Field label={t('join.folder')} hint={t('join.folderHint')} error={folder && !folderOk ? t('join.folderInvalid') : null}>
          {(id, d) => <TextInput id={id} aria-describedby={d} value={folder} placeholder="/home/you/src/project" onChange={(e) => setFolder(e.target.value)} />}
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

export function AccountSection() {
  const { model } = useApp();
  const t = useT();
  const status = useStore(model.status);
  const [login, setLogin] = useState<LoginStartResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dev, setDev] = useState({ relay: 'http://127.0.0.1:8787', name: '', email: '' });
  const account = status?.account ?? null;

  const start = async (): Promise<void> => {
    setError(null);
    try {
      const started = await model.transport.request('login.start', {});
      setLogin(started);
      await model.transport.request('login.wait', { timeout_secs: started.expires_in });
      setLogin(null);
      await model.reload();
    } catch (err) {
      setLogin(null);
      setError(toTransportError(err).message);
    }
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
            {status.machine_name} <span className="mono muted">{status.machine_id.slice(0, 12)}…</span>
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
              <p className="login-code-value">{login.user_code}</p>
              <div className="copy-row">
                <code className="copy-text">{login.verification_uri}</code>
                <IconButton icon="copy" label={t('common.copy')} onClick={() => void copyText(login.verification_uri).then((ok) => notify(ok ? t('common.copied') : t('common.copyFailed')))} />
              </div>
              <p className="field-hint">{t('account.waiting')}</p>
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
