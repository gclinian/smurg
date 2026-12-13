// The grant one other member has on THIS machine, and this machine's default grant for members without one
// (DESIGN.md section 3 rule 2), with what each choice lets them do said in plain words. Only changed fields are sent
// (grant.set and grant.default change only the fields given).
import { useEffect, useId, useState, type ReactNode } from 'react';
import type { Grant, MailPolicy, MemberView, Role } from '../../api/generated/index.ts';
import { API_SHARED } from '../../api/generated/limits.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp } from '../../app/context.tsx';
import { useT, type Key } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { useStore } from '../../state/store.ts';
import { Button, cx } from '../../ui/kit.tsx';

const ROLES: readonly { value: Role; label: Key; explain: Key }[] = [
  { value: 'viewer', label: 'grant.roleViewer', explain: 'grant.roleViewerExplain' },
  { value: 'editor', label: 'grant.roleEditor', explain: 'grant.roleEditorExplain' },
  { value: 'agent', label: 'grant.roleAgent', explain: 'grant.roleAgentExplain' },
];

const MAIL: readonly { value: MailPolicy; label: Key; explain: Key }[] = [
  { value: 'ask', label: 'grant.mailAsk', explain: 'grant.mailAskExplain' },
  { value: 'allow', label: 'grant.mailAllow', explain: 'grant.mailAllowExplain' },
];

/** The default grant: `agent` out of the box since 0.9.3 (every member may type here); `viewer` closes it. */
const DEFAULT_ROLES: readonly { value: Role; label: Key; explain: Key }[] = [
  { value: 'viewer', label: 'grant.roleViewer', explain: 'grant.defaultViewerExplain' },
  { value: 'editor', label: 'grant.roleEditor', explain: 'grant.defaultEditorExplain' },
  { value: 'agent', label: 'grant.roleAgent', explain: 'grant.defaultAgentExplain' },
];

const DEFAULT_MAIL: readonly { value: MailPolicy; label: Key; explain: Key }[] = [
  { value: 'ask', label: 'grant.mailAsk', explain: 'grant.defaultMailAskExplain' },
  { value: 'allow', label: 'grant.mailAllow', explain: 'grant.defaultMailAllowExplain' },
];

/** What grant.set (or grant.default) needs to turn `from` into `to`; null when nothing changed. */
export function grantChange(from: Grant, to: Grant): { role?: Role; mail?: MailPolicy } | null {
  const change: { role?: Role; mail?: MailPolicy } = {};
  if (from.role !== to.role) change.role = to.role;
  if (from.mail !== to.mail) change.mail = to.mail;
  return Object.keys(change).length > 0 ? change : null;
}

interface FormText {
  readonly label: string;
  readonly roleLegend: string;
  readonly mailLegend: string;
  readonly saved: string;
  readonly vars: Record<string, string>;
}

/** The radio groups, Save and Undo: shared by a member's grant and the machine's default. */
function GrantChoices({
  current,
  roles,
  mails,
  text,
  agentNote,
  note,
  action,
  onSave,
}: {
  current: Grant;
  roles: typeof ROLES;
  mails: typeof MAIL;
  text: FormText;
  agentNote?: string;
  /** A line under the choices (what saving means for this grant). */
  note?: string;
  /** One more action beside Save (a member's "Follow the default"). */
  action?: ReactNode;
  onSave: (change: { role?: Role; mail?: MailPolicy }) => Promise<void>;
}) {
  const t = useT();
  const [draft, setDraft] = useState<Grant>(current);
  const [busy, setBusy] = useState(false);
  const roleName = useId();
  const mailName = useId();
  // A grant changed elsewhere (another window, the CLI) replaces an untouched draft.
  useEffect(() => setDraft(current), [current.role, current.mail]);
  const change = grantChange(current, draft);

  const save = async (): Promise<void> => {
    if (!change) return;
    setBusy(true);
    try {
      await onSave(change);
      notify(text.saved);
    } catch (error) {
      notify(t('grant.saveFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="grant"
      aria-label={text.label}
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <fieldset className="choice-group">
        <legend>{text.roleLegend}</legend>
        {roles.map((role) => (
          <label key={role.value} className={cx('choice', draft.role === role.value && 'choice-on', role.value === 'agent' && 'choice-strong')}>
            <input type="radio" name={roleName} value={role.value} checked={draft.role === role.value} onChange={() => setDraft({ ...draft, role: role.value })} />
            <span className="choice-label">{t(role.label)}</span>
            <span className="choice-explain">{t(role.explain, text.vars)}</span>
          </label>
        ))}
      </fieldset>
      <fieldset className="choice-group">
        <legend>{text.mailLegend}</legend>
        {mails.map((mail) => (
          <label key={mail.value} className={cx('choice', draft.mail === mail.value && 'choice-on')}>
            <input type="radio" name={mailName} value={mail.value} checked={draft.mail === mail.value} onChange={() => setDraft({ ...draft, mail: mail.value })} />
            <span className="choice-label">{t(mail.label)}</span>
            <span className="choice-explain">{t(mail.explain, text.vars)}</span>
          </label>
        ))}
        {draft.role === 'agent' && agentNote && <p className="field-hint">{agentNote}</p>}
      </fieldset>
      {note && <p className="field-hint">{note}</p>}
      <div className="grant-actions">
        <Button variant="primary" type="submit" disabled={!change || busy}>
          {busy ? t('common.saving') : t('grant.save')}
        </Button>
        {change && (
          <Button variant="ghost" onClick={() => setDraft(current)}>
            {t('common.reset')}
          </Button>
        )}
        {action}
      </div>
    </form>
  );
}

/**
 * The grant of one other member; a member without a grant of their own shows the machine's default. A member with a
 * grant of their own can follow the default again (`grant.set` with `reset`, as `smurg grant <member> --reset`); for
 * a member who follows it, the form says that saving gives them a grant of their own. `older`: the daemon runs an
 * older smurg, which has neither a default grant nor `reset`.
 */
export function GrantsForm({ member, machineName, older = false }: { member: MemberView; machineName: string; older?: boolean }) {
  const { model } = useApp();
  const t = useT();
  const defaultGrant = useStore(model.roster, (r) => r.defaultGrant);
  const [resetting, setResetting] = useState(false);
  const current = member.grant ?? defaultGrant;
  if (!current) return null;
  const vars = { member: member.name, machine: machineName };
  const followDefault = async (): Promise<void> => {
    setResetting(true);
    try {
      await model.resetGrant(member.user_id);
      notify(t('grant.followedDefault', vars));
    } catch (error) {
      notify(t('grant.saveFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setResetting(false);
    }
  };
  return (
    <GrantChoices
      current={current}
      roles={ROLES}
      mails={MAIL}
      text={{ label: t('grant.formLabel', vars), roleLegend: t('grant.roleLegend', vars), mailLegend: t('grant.mailLegend', vars), saved: t('grant.saved', vars), vars }}
      agentNote={t('grant.agentMailNote', vars)}
      note={!older && member.grant_is_default ? t('grant.followsDefaultNote', vars) : undefined}
      action={
        !older && !member.grant_is_default ? (
          <Button variant="ghost" disabled={resetting} onClick={() => void followDefault()} title={t('grant.followDefaultHint', vars)}>
            {t('grant.followDefault')}
          </Button>
        ) : undefined
      }
      onSave={(change) => model.setGrant(member.user_id, change)}
    />
  );
}

/** This machine's default grant for members without a grant of their own (every workspace). */
export function DefaultGrantForm({ machineName }: { machineName: string }) {
  const { model } = useApp();
  const t = useT();
  const current = useStore(model.roster, (r) => r.defaultGrant);
  // A daemon before 0.9.3 refuses agent as the default.
  const agentDefault = useStore(model.status, (s) => (s?.api ?? 0) >= API_SHARED);
  const vars = { machine: machineName };
  if (!current) return null;
  return (
    <GrantChoices
      current={current}
      roles={agentDefault ? DEFAULT_ROLES : DEFAULT_ROLES.filter((r) => r.value !== 'agent')}
      mails={DEFAULT_MAIL}
      text={{ label: t('grant.defaultFormLabel', vars), roleLegend: t('grant.defaultRoleLegend'), mailLegend: t('grant.defaultMailLegend'), saved: t('grant.defaultSaved', vars), vars }}
      onSave={(change) => model.setDefaultGrant(change)}
    />
  );
}
