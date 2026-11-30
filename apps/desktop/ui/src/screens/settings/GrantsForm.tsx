// The grant one other member has on THIS machine (DESIGN.md section 3 rule 2), with what each choice lets them do
// said in plain words. Only changed fields are sent (grant.set changes only the fields given).
import { useEffect, useId, useState } from 'react';
import type { Grant, MailPolicy, MemberView, Role } from '../../api/generated/index.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp } from '../../app/context.tsx';
import { useT, type Key } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { Button, cx } from '../../ui/kit.tsx';

export const DEFAULT_GRANT: Grant = { role: 'viewer', mail: 'ask' };

const ROLES: readonly { value: Role; label: Key; explain: Key }[] = [
  { value: 'viewer', label: 'grant.roleViewer', explain: 'grant.roleViewerExplain' },
  { value: 'editor', label: 'grant.roleEditor', explain: 'grant.roleEditorExplain' },
  { value: 'agent', label: 'grant.roleAgent', explain: 'grant.roleAgentExplain' },
];

const MAIL: readonly { value: MailPolicy; label: Key; explain: Key }[] = [
  { value: 'ask', label: 'grant.mailAsk', explain: 'grant.mailAskExplain' },
  { value: 'allow', label: 'grant.mailAllow', explain: 'grant.mailAllowExplain' },
];

/** What grant.set needs to turn `from` into `to`; null when nothing changed. */
export function grantChange(from: Grant, to: Grant): { role?: Role; mail?: MailPolicy } | null {
  const change: { role?: Role; mail?: MailPolicy } = {};
  if (from.role !== to.role) change.role = to.role;
  if (from.mail !== to.mail) change.mail = to.mail;
  return Object.keys(change).length > 0 ? change : null;
}

export function GrantsForm({ member, machineName }: { member: MemberView; machineName: string }) {
  const { model } = useApp();
  const t = useT();
  const current = member.grant ?? DEFAULT_GRANT;
  const [draft, setDraft] = useState<Grant>(current);
  const [busy, setBusy] = useState(false);
  const roleName = useId();
  const mailName = useId();
  // A grant changed elsewhere (another window, the CLI) replaces an untouched draft.
  useEffect(() => setDraft(member.grant ?? DEFAULT_GRANT), [member.grant]);
  const change = grantChange(current, draft);
  const vars = { member: member.name, machine: machineName };

  const save = async (): Promise<void> => {
    if (!change) return;
    setBusy(true);
    try {
      await model.setGrant(member.user_id, change);
      notify(t('grant.saved', vars));
    } catch (error) {
      notify(t('grant.saveFailed', { message: toTransportError(error).message }), 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="grant"
      aria-label={t('grant.formLabel', vars)}
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <fieldset className="choice-group">
        <legend>{t('grant.roleLegend', vars)}</legend>
        {ROLES.map((role) => (
          <label key={role.value} className={cx('choice', draft.role === role.value && 'choice-on', role.value === 'agent' && 'choice-strong')}>
            <input type="radio" name={roleName} value={role.value} checked={draft.role === role.value} onChange={() => setDraft({ ...draft, role: role.value })} />
            <span className="choice-label">{t(role.label)}</span>
            <span className="choice-explain">{t(role.explain, vars)}</span>
          </label>
        ))}
      </fieldset>
      <fieldset className="choice-group">
        <legend>{t('grant.mailLegend', vars)}</legend>
        {MAIL.map((mail) => (
          <label key={mail.value} className={cx('choice', draft.mail === mail.value && 'choice-on')}>
            <input type="radio" name={mailName} value={mail.value} checked={draft.mail === mail.value} onChange={() => setDraft({ ...draft, mail: mail.value })} />
            <span className="choice-label">{t(mail.label)}</span>
            <span className="choice-explain">{t(mail.explain, vars)}</span>
          </label>
        ))}
        {draft.role === 'agent' && <p className="field-hint">{t('grant.agentMailNote', vars)}</p>}
      </fieldset>
      <div className="grant-actions">
        <Button variant="primary" type="submit" disabled={!change || busy}>
          {busy ? t('common.saving') : t('grant.save')}
        </Button>
        {change && (
          <Button variant="ghost" onClick={() => setDraft(current)}>
            {t('common.reset')}
          </Button>
        )}
      </div>
    </form>
  );
}
