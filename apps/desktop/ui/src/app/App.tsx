// The window: top bar (views, drawers, connection), the sidebar tree, the main area (terminals, code mode or
// settings) and the side drawer (inbox, mail, tasks). Keyboard shortcuts: app/shortcuts.ts.
import { useEffect, useState, type FormEvent } from 'react';
import { inviteFromDeepLink } from '../api/adapters.ts';
import { toTransportError } from '../api/transport.ts';
import { useT } from '../i18n/i18n.ts';
import { dismiss, notices } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { closePane, dropMissing, focusPane, toggleDrawer, type Drawer, type MainView } from '../state/ui.ts';
import { CodeMode } from '../screens/CodeMode.tsx';
import { InboxPanel } from '../screens/InboxPanel.tsx';
import { MailPanel } from '../screens/MailPanel.tsx';
import { NewSessionDialog } from '../screens/NewSessionDialog.tsx';
import { AccountSection, JoinSection, Settings, pendingInvite, settingsTab } from '../screens/settings/Settings.tsx';
import { Sidebar } from '../screens/Sidebar.tsx';
import { TasksPanel } from '../screens/TasksPanel.tsx';
import { TerminalArea } from '../screens/TerminalArea.tsx';
import { Icon, type IconName } from '../ui/icons.tsx';
import { Button, Field, IconButton, TextInput, cx } from '../ui/kit.tsx';
import { useApp } from './context.tsx';
import { matchShortcut, shortcutText } from './shortcuts.ts';

export function App() {
  const { model, ui } = useApp();
  const t = useT();
  const view = useStore(ui, (s) => s.view);
  const drawer = useStore(ui, (s) => s.drawer);
  const load = useStore(model.load);
  const workspaceId = useStore(model.workspaceId);
  const status = useStore(model.status);

  useShortcuts();
  useDeepLinks();
  usePrunePanes();

  const onboarding = load.state === 'ready' && status !== null && workspaceId === null;
  return (
    <div className={cx('app', drawer && 'app-drawer')}>
      <TopBar />
      <ConnectionBanner />
      {onboarding ? (
        <main className="onboarding" id="main">
          <Onboarding />
        </main>
      ) : (
        <>
          <Sidebar />
          <main className="main" id="main" aria-label={t('app.main')}>
            {view === 'terminals' && <TerminalArea />}
            {view === 'code' && <CodeMode />}
            {view === 'settings' && <Settings />}
          </main>
          {drawer && (
            <aside className="drawer" aria-label={t('app.drawer')}>
              <IconButton icon="close" className="drawer-close" label={t('common.close')} onClick={() => ui.set((s) => ({ ...s, drawer: null }))} />
              {drawer === 'inbox' && <InboxPanel />}
              {drawer === 'mail' && <MailPanel />}
              {drawer === 'tasks' && <TasksPanel />}
            </aside>
          )}
        </>
      )}
      <NewSessionDialog />
      <Notices />
    </div>
  );
}

function TopBar() {
  const { model, ui } = useApp();
  const t = useT();
  const view = useStore(ui, (s) => s.view);
  const drawer = useStore(ui, (s) => s.drawer);
  const inboxCount = useStore(model.inbox, (items) => items.length);
  const setView = (next: MainView): void => ui.set((s) => ({ ...s, view: next }));
  const views: { id: MainView; label: string; icon: IconName; key: string }[] = [
    { id: 'terminals', label: t('view.terminals'), icon: 'terminal', key: 'KeyT' },
    { id: 'code', label: t('view.code'), icon: 'code', key: 'KeyE' },
    { id: 'settings', label: t('view.settings'), icon: 'settings', key: 'Comma' },
  ];
  const drawers: { id: Exclude<Drawer, null>; label: string; icon: IconName; key: string }[] = [
    { id: 'inbox', label: t('view.inbox'), icon: 'inbox', key: 'KeyI' },
    { id: 'mail', label: t('view.mail'), icon: 'mail', key: 'KeyM' },
    { id: 'tasks', label: t('view.tasks'), icon: 'tasks', key: 'KeyK' },
  ];
  return (
    <header className="topbar">
      <a className="skip" href="#main">
        {t('app.skip')}
      </a>
      <span className="brand" aria-label="smurg">
        <span className="brand-mark" aria-hidden="true" />
        smurg
      </span>
      <nav className="views" aria-label={t('app.views')}>
        {views.map((v) => (
          <button key={v.id} type="button" className={cx('view-btn', view === v.id && 'view-on')} aria-current={view === v.id ? 'page' : undefined} onClick={() => setView(v.id)} title={`${v.label} (${shortcutText(v.key)})`}>
            <Icon name={v.icon} />
            <span>{v.label}</span>
          </button>
        ))}
      </nav>
      <span className="topbar-gap" />
      <div className="drawer-toggles" role="group" aria-label={t('app.drawers')}>
        {drawers.map((d) => (
          <button key={d.id} type="button" className={cx('view-btn', drawer === d.id && 'view-on')} aria-pressed={drawer === d.id} onClick={() => ui.set((s) => toggleDrawer(s, d.id))} title={`${d.label} (${shortcutText(d.key)})`}>
            <Icon name={d.icon} />
            <span>{d.label}</span>
            {d.id === 'inbox' && inboxCount > 0 && (
              <span className="count" aria-label={t('inbox.countLabel', { n: inboxCount })}>
                {inboxCount}
              </span>
            )}
          </button>
        ))}
      </div>
      <ConnectionPill />
    </header>
  );
}

function ConnectionPill() {
  const { model } = useApp();
  const t = useT();
  const c = useStore(model.connection);
  const text =
    c.state === 'connected'
      ? t('conn.connected')
      : c.state === 'starting_daemon'
        ? t('conn.starting')
        : c.state === 'connecting'
          ? t('conn.connecting')
          : c.state === 'no_smurg'
            ? t('conn.noSmurg')
            : t('conn.disconnected');
  return (
    <span className={cx('conn', `conn-${c.state}`)} role="status" title={(c.state === 'disconnected' || c.state === 'no_smurg') && c.message ? c.message : text}>
      <span className="conn-dot" aria-hidden="true" />
      <span>{text}</span>
      {model.transport.kind === 'mock' && <span className="conn-mock">{t('conn.mock')}</span>}
    </span>
  );
}

export function ConnectionBanner() {
  const { model } = useApp();
  const t = useT();
  const c = useStore(model.connection);
  const load = useStore(model.load);
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === model.workspaceId.get()) ?? null);
  const [seenProblems, setSeenProblems] = useState<string | null>(null);
  if (c.state === 'connected') {
    if (load.state !== 'error' && workspace?.damaged) {
      return (
        <div className="banner banner-error banner-warn" role="alert">
          <strong>{t('workspace.damagedTitle', { name: workspace.name })}</strong>
          <span>{t('workspace.damagedBody', { what: workspace.damaged })}</span>
        </div>
      );
    }
    const problems = workspace?.problems ?? [];
    const problemsKey = `${workspace?.id ?? ''}:${problems.join('\n')}`;
    if (load.state !== 'error' && workspace && problems.length > 0 && seenProblems !== problemsKey) {
      return (
        <div className="banner banner-warn" role="status">
          <strong>{t('workspace.problemsTitle', { name: workspace.name })}</strong>
          <ul className="banner-list">
            {problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
          <span>{t('workspace.problemsNote')}</span>
          <Button size="sm" onClick={() => setSeenProblems(problemsKey)}>
            {t('common.dismiss')}
          </Button>
        </div>
      );
    }
    if (load.state !== 'error') return null;
    return (
      <div className="banner banner-error" role="alert">
        {t('conn.loadFailed', { message: load.error ?? '' })}
        <Button size="sm" onClick={() => void model.reload()}>
          {t('common.retry')}
        </Button>
      </div>
    );
  }
  if (c.state === 'no_smurg') {
    return (
      <div className="banner banner-error" role="alert">
        <span>{t('conn.bannerNoSmurg')}</span>
        {c.message && <span className="banner-detail">{c.message}</span>}
      </div>
    );
  }
  const text =
    c.state === 'starting_daemon'
      ? t('conn.bannerStarting')
      : c.state === 'connecting'
        ? t('conn.bannerConnecting')
        : c.retry_in_ms !== undefined
          ? t('conn.bannerRetry', { seconds: Math.max(1, Math.round(c.retry_in_ms / 1000)) })
          : t('conn.bannerLost');
  return (
    <div className="banner" role="status">
      <span>{text}</span>
      {c.state === 'disconnected' && c.message && <span className="banner-detail">{c.message}</span>}
    </div>
  );
}

function Notices() {
  const list = useStore(notices);
  const t = useT();
  return (
    <div className="notices" aria-live="polite">
      {list.map((n) => (
        <div key={n.id} className={cx('notice', `notice-${n.tone}`)} role={n.tone === 'error' ? 'alert' : undefined}>
          <span>{n.text}</span>
          <IconButton icon="close" label={t('common.dismiss')} onClick={() => dismiss(n.id)} />
        </div>
      ))}
    </div>
  );
}

function Onboarding() {
  const { model } = useApp();
  const t = useT();
  const account = useStore(model.status, (s) => s?.account ?? null);
  const [folder, setFolder] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const create = (event: FormEvent): void => {
    event.preventDefault();
    setError(null);
    model.transport
      .request('workspace.create', { folder: folder.trim(), ...(name.trim() ? { name: name.trim() } : {}) })
      .then(() => model.reload())
      .catch((e: unknown) => setError(toTransportError(e).message));
  };
  return (
    <div className="onboard">
      <h1>{t('onboard.title')}</h1>
      <p className="section-lead">{t('onboard.lead')}</p>
      {!account && (
        <div className="onboard-card">
          <AccountSection />
        </div>
      )}
      <div className="onboard-grid">
        <div className="onboard-card">
          <h3 className="section-title">{t('onboard.createTitle')}</h3>
          <p className="section-lead">{t('onboard.createLead')}</p>
          <form className="form" onSubmit={create}>
            <Field label={t('onboard.folder')} hint={t('onboard.folderHint')}>
              {(id, d) => <TextInput id={id} aria-describedby={d} value={folder} placeholder="/home/you/src/project" onChange={(e) => setFolder(e.target.value)} />}
            </Field>
            <Field label={t('onboard.name')} hint={t('onboard.nameHint')}>
              {(id, d) => <TextInput id={id} aria-describedby={d} value={name} onChange={(e) => setName(e.target.value)} />}
            </Field>
            {error && (
              <p className="form-error" role="alert">
                {error}
              </p>
            )}
            <div>
              <Button variant="primary" type="submit" disabled={!folder.startsWith('/') || !account}>
                {t('onboard.create')}
              </Button>
            </div>
          </form>
        </div>
        <div className="onboard-card">
          <JoinSection />
        </div>
      </div>
    </div>
  );
}

function useShortcuts(): void {
  const { ui } = useApp();
  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      const id = matchShortcut(event);
      if (!id) return;
      event.preventDefault();
      ui.set((s) => {
        switch (id) {
          case 'newSession':
            return { ...s, newSession: { open: true, machine: null } };
          case 'terminals':
            return { ...s, view: 'terminals' };
          case 'code':
            return { ...s, view: 'code' };
          case 'settings':
            return { ...s, view: 'settings' };
          case 'inbox':
          case 'mail':
          case 'tasks':
            return toggleDrawer(s, id);
          case 'closePane':
            return closePane(s, s.focused);
          case 'pane1':
          case 'pane2':
          case 'pane3':
          case 'pane4':
            return focusPane(s, Number(id.slice(4)) - 1);
        }
      });
      if (id.startsWith('pane')) {
        requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-pane="${ui.get().focused}"] .xterm-helper-textarea`)?.focus());
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [ui]);
}

function useDeepLinks(): void {
  const { model, ui } = useApp();
  const t = useT();
  useEffect(
    () =>
      model.transport.onDeepLink((url) => {
        const invite = inviteFromDeepLink(url);
        if (!invite) return;
        pendingInvite.set(invite);
        settingsTab.set('join');
        ui.set((s) => ({ ...s, view: 'settings' }));
      }),
    [model, ui, t],
  );
}

/**
 * A session that is gone from a machine whose list is known leaves its pane. Not while its machine is offline (its
 * list is empty then): the pane stays and says the machine is offline; when it is back, its list decides.
 */
function usePrunePanes(): void {
  const { model, ui } = useApp();
  const sessions = useStore(model.sessions);
  const members = useStore(model.roster, (r) => r.members);
  const thisMachine = useStore(model.status, (s) => s?.machine_id ?? null);
  useEffect(() => {
    const offline = (machine: string): boolean => machine !== thisMachine && !(members.some((m) => m.machines.some((x) => x.machine_id === machine && x.online)));
    ui.set((s) => dropMissing(s, (ref) => offline(ref.machine) || !(ref.machine in sessions) || (sessions[ref.machine] ?? []).some((x) => x.id === ref.session)));
  }, [sessions, members, thisMachine, ui]);
}
