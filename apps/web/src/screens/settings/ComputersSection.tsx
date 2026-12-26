// Settings, Your computers: always about THIS computer (the local model), whichever computer the window shows. Its
// name and fingerprint, what the account's other computers may do here (`own_computers`), and each computer this
// one has met, with Allow and Block (DESIGN.md section 6a).
import { useId, useState } from 'react';
import type { ComputerView, OwnAccess, OwnPolicy } from '../../api/generated/index.ts';
import { API_FORGET } from '../../api/generated/limits.ts';
import { explainError } from '../../api/refusals.ts';
import { SeenText, shownName, useComputers } from '../../app/Computers.tsx';
import { ForgetComputer } from '../../app/ForgetComputer.tsx';
import { useApp, useWeb } from '../../app/context.tsx';
import { useT, type Key } from '../../i18n/i18n.ts';
import { fingerprint } from '../../state/computers.ts';
import { hasComputers } from '../../state/model.ts';
import { notify } from '../../state/notices.ts';
import { useStore } from '../../state/store.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { Badge, Button, cx } from '../../ui/kit.tsx';

const POLICIES: readonly { value: OwnPolicy; label: Key; help: Key }[] = [
  { value: 'allow', label: 'computers.policyAllow', help: 'computers.policyAllowHelp' },
  { value: 'ask', label: 'computers.policyAsk', help: 'computers.policyAskHelp' },
  { value: 'off', label: 'computers.policyOff', help: 'computers.policyOffHelp' },
];

const ACCESS: Record<OwnAccess, { key: Key; tone: 'ok' | 'warn' | 'bad' | 'neutral' }> = {
  allowed: { key: 'computers.accessAllowed', tone: 'ok' },
  waiting: { key: 'computers.accessWaiting', tone: 'warn' },
  blocked: { key: 'computers.accessBlocked', tone: 'bad' },
  off: { key: 'computers.accessOff', tone: 'neutral' },
};

const LETS_YOU: Record<OwnAccess, Key> = {
  allowed: 'computers.letsAllowed',
  waiting: 'computers.letsWaiting',
  blocked: 'computers.letsBlocked',
  off: 'computers.letsOff',
};

export function ComputersSection() {
  const { local } = useApp();
  const { web } = useWeb();
  const t = useT();
  const status = useStore(local.status);
  const computers = useComputers();
  const [busy, setBusy] = useState(false);
  const name = useId();
  if (!status) return null;
  const machineName = status.machine_name;
  if (!hasComputers(status)) {
    return (
      <section aria-labelledby="computers-title">
        <h3 id="computers-title" className="section-title">
          {t('settings.tabComputers')}
        </h3>
        <p className="panel-note">{t('settings.olderDaemon')}</p>
      </section>
    );
  }
  const setPolicy = async (policy: OwnPolicy): Promise<void> => {
    setBusy(true);
    try {
      await local.setOwnComputers(policy);
    } catch (error) {
      notify(t('computers.policyFailed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <section aria-labelledby="computers-title">
      <h3 id="computers-title" className="section-title">
        {web ? t('web.thisBrowser') : t('computers.thisTitle')}
      </h3>
      <dl className="facts">
        <dt>{t('computers.name')}</dt>
        <dd>{machineName}</dd>
        <dt>{t('computers.fingerprint')}</dt>
        <dd className="mono">{fingerprint(status.machine_id)}</dd>
      </dl>
      <p className="field-hint">{t('computers.fingerprintHint')}</p>
      {!web && (
      <fieldset className="choice-group computers-policy">
        <legend>{t('computers.policyTitle', { name: machineName })}</legend>
        {POLICIES.map((p) => (
          <label key={p.value} className={cx('choice', status.own_computers === p.value && 'choice-on', p.value === 'allow' && 'choice-strong')}>
            <input type="radio" name={name} value={p.value} checked={status.own_computers === p.value} disabled={busy} onChange={() => void setPolicy(p.value)} />
            <span className="choice-label">{t(p.label)}</span>
            <span className="choice-explain">{t(p.help)}</span>
          </label>
        ))}
      </fieldset>
      )}
      <h4 className="field-label computers-list-title">{web ? t('computers.otherTitle') : t('computers.listTitle')}</h4>
      {!status.computers_online && (
        <p className="panel-note">
          {t('computers.relayOffline')} {status.computers_error && <span className="banner-detail">{status.computers_error}</span>}
        </p>
      )}
      {computers.length === 0 ? (
        <p className="panel-note">{t('computers.otherNone')}</p>
      ) : (
        <ul className="computer-list">
          {computers.map((c) => (
            <ComputerRow key={c.machine_id} computer={c} />
          ))}
        </ul>
      )}
    </section>
  );
}

function ComputerRow({ computer: c }: { computer: ComputerView }) {
  const { local } = useApp();
  const { web } = useWeb();
  const t = useT();
  const [busy, setBusy] = useState(false);
  const access = ACCESS[c.access];
  const computers = useComputers();
  const status = useStore(local.status);
  const forgets = !c.online && c.access !== 'blocked' && (web || (status?.api ?? 0) >= API_FORGET);
  const act = async (allow: boolean): Promise<void> => {
    if (!allow) {
      const yes = await confirmAction({ title: t('computers.blockConfirm', { name: c.name }), body: t('computers.blockConfirmBody', { name: c.name }), confirm: t('computers.block'), danger: true });
      if (!yes) return;
    }
    setBusy(true);
    try {
      if (allow) await local.allowComputer(c.machine_id);
      else await local.blockComputer(c.machine_id);
    } catch (error) {
      notify(t('computers.actionFailed', { message: explainError(error) }), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <li className="computer-row" aria-label={c.name}>
      <div className="computer-card-head">
        <strong>{c.name}</strong>
        <SeenText computer={c} />
        {c.version && <span className="computer-version">smurg {c.version}</span>}
        <span className="mono muted">{c.fingerprint}</span>
      </div>
      <dl className="facts computer-facts">
        {!web && (
          <>
            <dt>{t('computers.mayHereLabel')}</dt>
            <dd>
              <Badge tone={access.tone}>{t(access.key)}</Badge>
            </dd>
          </>
        )}
        <dt>{t('computers.letsYouLabel')}</dt>
        <dd>{c.lets_you ? t(LETS_YOU[c.lets_you]) : t('computers.letsUnknown')}</dd>
        {(c.workspaces ?? []).length > 0 && (
          <>
            <dt>{t('computers.workspacesLabel')}</dt>
            <dd>{(c.workspaces ?? []).map((w) => w.name).join(', ')}</dd>
          </>
        )}
      </dl>
      <div className="card-actions">
        {c.access !== 'allowed' && c.access !== 'off' && (
          <Button size="sm" variant={c.access === 'waiting' ? 'primary' : undefined} disabled={busy} aria-label={t('computers.allowLabel', { name: c.name })} onClick={() => void act(true)}>
            {t('computers.allow')}
          </Button>
        )}
        {!web && c.access !== 'blocked' && (
          <Button size="sm" variant="ghost" disabled={busy} aria-label={t('computers.blockLabel', { name: c.name })} onClick={() => void act(false)}>
            {t('computers.block')}
          </Button>
        )}
        {forgets && <ForgetComputer computer={c} name={shownName(c, computers, status?.machine_name ?? '')} />}
      </div>
    </li>
  );
}
