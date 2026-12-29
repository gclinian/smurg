// Settings: the person's own. The account and the app's version, their computers, joining by link (a computer's
// window only), language and look. A workspace's own settings are in WorkspaceSettings.tsx.
import { useEffect, useRef, useState } from 'react';
import { isInviteLink, thisMachineName } from '../../api/adapters.ts';
import type { LoginStartResult } from '../../api/generated/index.ts';
import { openUrl } from '../../api/open-url.ts';
import { explainError } from '../../api/refusals.ts';
import { toTransportError } from '../../api/transport.ts';
import { useApp, useWeb } from '../../app/context.tsx';
import { useNavigation } from '../../app/navigation.ts';
import { SHORTCUTS, shortcutText } from '../../app/shortcuts.ts';
import { setLocaleChoice, useT, localeChoice, type LocaleChoice } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { setThemeChoice, themeChoice, type ThemeChoice } from '../../state/prefs.ts';
import { settingsTab, type SettingsTab } from '../../state/settings-tab.ts';
import { useStore } from '../../state/store.ts';
import { examplePath } from '../../ui/format.ts';
import { Icon } from '../../ui/icons.tsx';
import { Button, Field, Select, TextArea, TextInput, cx } from '../../ui/kit.tsx';
import { usePlan } from '../../state/plan.ts';
import { PlanSection } from '../../web/plan/PlanSection.tsx';
import { ComputersSection } from './ComputersSection.tsx';

export { settingsTab, type SettingsTab };

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * The person's own settings: the account, their computers, the language and look. A page of its own, with no
 * workspace around it: what belongs to one workspace is in that workspace (WorkspaceSettings.tsx).
 */
export function Settings() {
  const t = useT();
  const go = useNavigation();
  const chosen = useStore(settingsTab);
  const { web } = useWeb();
  const plan = usePlan();
  const all: { id: SettingsTab; label: string }[] = [
    { id: 'account', label: t('settings.tabAccount') },
    { id: 'plan', label: t('plan.tab') },
    { id: 'computers', label: t('settings.tabComputers') },
    { id: 'preferences', label: t('settings.tabPreferences') },
    { id: 'join', label: t('settings.tabJoin') },
  ];
  // The hosted page joins from its home page, and it alone has the account's plan (where the relay has one).
  const tabs = all.filter((item) => (item.id === 'join' ? !web : item.id === 'plan' ? web && plan !== null : true));
  const tab = tabs.some((item) => item.id === chosen) ? chosen : 'account';
  return (
    <div className="settings">
      <nav className="settings-nav" aria-label={t('settings.title')}>
        {/* The page has no sidebar: the way back to where the person was is here, at the top left. */}
        <button type="button" className="back-home settings-back" onClick={go.settings}>
          <Icon name="arrowLeft" />
          <span>{t('common.back')}</span>
        </button>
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
        <p className="field-hint settings-nav-note">{t('settings.workspaceNote')}</p>
      </nav>
      <div className="settings-body">
        {tab === 'join' && <JoinSection />}
        {tab === 'computers' && <ComputersSection />}
        {tab === 'account' && <AccountSection />}
        {tab === 'plan' && <PlanSection />}
        {tab === 'preferences' && <PreferencesSection />}
      </div>
    </div>
  );
}

export function JoinSection({ onJoined }: { onJoined?: () => void }) {
  const { model, machine } = useApp();
  const t = useT();
  const shownName = useStore(model.status, (s) => s?.machine_name ?? '');
  const [link, setLink] = useState('');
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
  const linkOk = isInviteLink(link);
  const folderOk = folder.startsWith('/') || /^[A-Za-z]:[\\/]/.test(folder);
  const join = async (): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      await model.transport.request('join', { link: link.trim(), folder: folder.trim(), ...(machineName.trim() ? { machine_name: machineName.trim() } : {}) });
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
