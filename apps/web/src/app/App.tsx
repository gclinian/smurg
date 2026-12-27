// The window: top bar (code mode, drawers, connection, settings), the sidebar tree, the main area (terminals, code
// mode or the workspace's settings) and the side drawer (inbox, mail, tasks); the person's own Settings are a page
// with no workspace around it. Keyboard shortcuts: app/shortcuts.ts.
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { toTransportError } from '../api/transport.ts';
import { useT } from '../i18n/i18n.ts';
import { dismiss, notices } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { readPanes, writePanes } from '../state/pane-memory.ts';
import { closePane, dropMissing, focusPane, restorePanes, savedPanesOf, toggleDrawer, type Drawer } from '../state/ui.ts';
import { CodeMode } from '../screens/CodeMode.tsx';
import { InboxPanel } from '../screens/InboxPanel.tsx';
import { MailPanel } from '../screens/MailPanel.tsx';
import { NewSessionDialog } from '../screens/NewSessionDialog.tsx';
import { AccountSection, JoinSection, Settings } from '../screens/settings/Settings.tsx';
import { WorkspaceSettings } from '../screens/settings/WorkspaceSettings.tsx';
import { Sidebar } from '../screens/Sidebar.tsx';
import { TasksPanel } from '../screens/TasksPanel.tsx';
import { TerminalArea } from '../screens/TerminalArea.tsx';
import { examplePath } from '../ui/format.ts';
import { Icon, type IconName } from '../ui/icons.tsx';
import { Button, Field, IconButton, TextInput, cx, useInterval } from '../ui/kit.tsx';
import { AccountMenu } from './AccountMenu.tsx';
import { useApp, useWeb } from './context.tsx';
import { BackHome } from './BackHome.tsx';
import { useNavigation } from './navigation.ts';
import { usePlanAddress } from '../web/plan/actions.ts';
import { Home, useWebJoins } from '../web/Home.tsx';
import { homeOpen } from '../web/home-state.ts';
import { LinkBanner, OtherComputersCard, ViewedComputer, WaitingComputerBanner } from './Computers.tsx';
import { returnKeyboard } from '../terminal/keyboard.ts';
import { SELECTABLE_CONTENT, suppressNativeMenu } from './context-menu.ts';
import { matchShortcut, shortcutText } from './shortcuts.ts';
import { RemoveWorkspaceButton } from '../screens/settings/RemoveWorkspace.tsx';

export function App() {
  const { model, ui } = useApp();
  const t = useT();
  const view = useStore(ui, (s) => s.view);
  const drawer = useStore(ui, (s) => s.drawer);
  const load = useStore(model.load);
  const workspaceId = useStore(model.workspaceId);
  const status = useStore(model.status);

  const { web, browser } = useWeb();
  const home = useStore(homeOpen);

  useShortcuts();
  usePrunePanes();
  usePaneMemory();
  useStatusWatch();
  useEffect(() => suppressNativeMenu(document), []);
  // The window comes to the front (also right after the app started and restored its panes): the keyboard rule again.
  useEffect(() => {
    const onFocus = (): void => returnKeyboard();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, []);
  // A press of the mouse on the interface takes the focus from the terminal, and WebKit gives it to nothing (it does
  // not focus a clicked button): the rule again. Not when the press selected text: taking the focus would clear it.
  // That is a press that began in text (it may end outside): one on the interface leaves an older selection as it is.
  useEffect(() => {
    let inText = false;
    const onDown = (event: PointerEvent): void => {
      inText = event.target instanceof Element && event.target.closest(SELECTABLE_CONTENT.join(', ')) !== null;
    };
    const onUp = (): void => {
      const selection = window.getSelection();
      if (inText && selection && !selection.isCollapsed && selection.toString() !== '') return;
      returnKeyboard();
    };
    window.addEventListener('pointerdown', onDown);
    window.addEventListener('pointerup', onUp);
    return () => {
      window.removeEventListener('pointerdown', onDown);
      window.removeEventListener('pointerup', onUp);
    };
  }, []);
  // A drawer closes (by a shortcut too): what had the focus in it is gone, so the rule again.
  useEffect(() => {
    if (!drawer) return;
    return () => {
      if (!ui.get().drawer) returnKeyboard();
    };
  }, [drawer, ui]);

  const onboarding = load.state === 'ready' && status !== null && workspaceId === null;
  const settings = view === 'settings';
  return (
    <div className={cx('app', drawer && !settings && 'app-drawer')}>
      <TopBar />
      <div className="banners">
        <ConnectionBanner />
        <WaitingComputerBanner />
        {web && <WebJoins />}
      </div>
      {web && view !== 'settings' && load.state !== 'idle' && (home || (browser && status !== null && workspaceId === null)) ? (
        <main className="onboarding onboarding-home" id="main">
          <Home />
        </main>
      ) : onboarding ? (
        view === 'settings' ? (
          <main className="main main-full" id="main" aria-label={t('app.main')}>
            <Settings />
          </main>
        ) : (
          <main className="onboarding" id="main">
            {web && <BackHome />}
            <Onboarding />
          </main>
        )
      ) : (
        <>
          {/* Settings are the person's own: a page with no workspace around it. The terminals stay mounted under it. */}
          {!settings && <Sidebar />}
          <main className={cx('main', settings && 'main-full')} id="main" aria-label={t('app.main')}>
            <TerminalArea visible={view === 'terminals'} />
            {view === 'code' && <CodeMode />}
            {view === 'workspace' && <WorkspaceSettings />}
            {settings && <Settings />}
          </main>
          {drawer && !settings && (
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

/** The joins the hosted page waits for (nothing to show: the home page lists them). */
function WebJoins() {
  useWebJoins();
  usePlanAddress();
  return null;
}

/**
 * The top bar: the mark (on the hosted page it leads home), the computer the page works through, and at the right
 * end code mode, the panels, the connection, Settings and the account. The terminals are what a workspace shows
 * by itself: Code and Settings are toggles, and the second press goes back (app/navigation.ts).
 */
function TopBar() {
  const { model, ui } = useApp();
  const t = useT();
  const go = useNavigation();
  const view = useStore(ui, (s) => s.view);
  const drawer = useStore(ui, (s) => s.drawer);
  const inboxCount = useStore(model.inbox, (items) => items.length);
  const none = useNoWorkspace();
  const { web, browser } = useWeb();
  const home = useStore(homeOpen);
  /** The hosted page's home is on screen: nothing of a workspace is in the bar. */
  const atHome = web && view !== 'settings' && (home || (browser && none));
  // Without a workspace there is nothing to show in code mode or the panels. The hosted page leaves them out; the
  // window of a computer says why instead of doing nothing.
  const tools = web ? !none && !atHome && view !== 'settings' : true;
  const codeOn = view === 'code' && !none;
  const settingsOn = view === 'settings';
  const drawers: { id: Exclude<Drawer, null>; label: string; icon: IconName; key: string }[] = [
    { id: 'inbox', label: t('view.inbox'), icon: 'inbox', key: 'KeyI' },
    { id: 'mail', label: t('view.mail'), icon: 'mail', key: 'KeyM' },
    { id: 'tasks', label: t('view.tasks'), icon: 'tasks', key: 'KeyK' },
  ];
  const brand = (
    <>
      <span className="brand-mark" aria-hidden="true" />
      smurg
    </>
  );
  return (
    <header className="topbar">
      <a className="skip" href="#main">
        {t('app.skip')}
      </a>
      {web ? (
        <button type="button" className="brand brand-home" aria-label={t('web.brandHome')} title={t('web.home')} onClick={go.home}>
          {brand}
        </button>
      ) : (
        <span className="brand" aria-label="smurg">
          {brand}
        </span>
      )}
      {!atHome && !(web && view === 'settings') && <ViewedComputer />}
      <span className="topbar-gap" />
      {tools && (
        <button
          type="button"
          className={cx('view-btn', 'view-code', codeOn && 'view-on', none && 'view-off')}
          aria-pressed={none ? undefined : codeOn}
          aria-disabled={none || undefined}
          onClick={() => !none && go.code()}
          title={none ? t('view.needsWorkspace', { what: t('view.code') }) : `${codeOn ? t('view.codeBack') : t('view.code')} (${shortcutText('KeyE')})`}
        >
          <Icon name="code" />
          <span>{t('view.code')}</span>
        </button>
      )}
      {/* A browser has no inbox, mail or tasks of its own: they are on the person's computer. */}
      {tools && !browser && (
        <div className="drawer-toggles" role="group" aria-label={t('app.drawers')}>
          {drawers.map((d) => (
            <button
              key={d.id}
              type="button"
              className={cx('view-btn', drawer === d.id && !none && 'view-on', none && 'view-off')}
              aria-pressed={none ? undefined : drawer === d.id}
              aria-disabled={none || undefined}
              onClick={() => !none && ui.set((s) => toggleDrawer(s, d.id))}
              title={none ? t('view.needsWorkspace', { what: d.label }) : `${d.label} (${shortcutText(d.key)})`}
            >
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
      )}
      <ConnectionPill />
      <button
        type="button"
        className={cx('view-btn', 'view-icon', 'view-settings', settingsOn && 'view-on')}
        aria-label={t('view.settings')}
        aria-pressed={settingsOn}
        title={`${settingsOn ? t('view.settingsBack') : t('view.settings')} (${shortcutText('Comma')})`}
        onClick={go.settings}
      >
        <Icon name="settings" />
      </button>
      <AccountMenu />
    </header>
  );
}

/** The daemon answered and this computer is in no workspace (the welcome page is shown). */
function useNoWorkspace(): boolean {
  const { model } = useApp();
  const ready = useStore(model.load, (l) => l.state === 'ready');
  const hasStatus = useStore(model.status, (s) => s !== null);
  const workspaceId = useStore(model.workspaceId);
  return ready && hasStatus && workspaceId === null;
}

/**
 * The app's connection to the smurg daemon on this computer, said as such: it is not the workspace's connection to
 * the relay (the sidebar's Online/Offline), and it is there before any login.
 */
function ConnectionPill() {
  const { web } = useWeb();
  return web ? <RelayPill /> : <DaemonPill />;
}

/** The hosted page: whether it reaches the relay. */
function RelayPill() {
  const { local } = useApp();
  const t = useT();
  const online = useStore(local.status, (s) => s?.computers_online ?? false);
  const error = useStore(local.status, (s) => s?.computers_error ?? null);
  return (
    <span className={cx('conn', online ? 'conn-connected' : 'conn-connecting')} role="status" title={error ?? undefined}>
      <span className="conn-dot" aria-hidden="true" />
      <span>{online ? t('web.connected') : t('web.connecting')}</span>
    </span>
  );
}

function DaemonPill() {
  const { local: model } = useApp();
  const t = useT();
  const c = useStore(model.connection);
  const text =
    c.state === 'connected'
      ? t('conn.connected')
      : c.state === 'connecting'
        ? t('conn.connecting')
        : t('conn.disconnected');
  const hint = c.state === 'disconnected' && c.message ? c.message : c.state === 'connected' ? t('conn.connectedHint') : text;
  return (
    <span className={cx('conn', `conn-${c.state}`)} role="status" title={hint}>
      <span className="conn-dot" aria-hidden="true" />
      <span>{text}</span>
      {model.transport.kind === 'mock' && <span className="conn-mock">{t('conn.mock')}</span>}
    </span>
  );
}

/**
 * The connection to this computer's daemon first (`local`); while it is up, the link to the computer shown when that
 * is another one (LinkBanner), then the shown workspace's damage, problems or failed load.
 */
export function ConnectionBanner() {
  const { local, model, machine, ui } = useApp();
  const t = useT();
  const c = useStore(local.connection);
  const linked = useStore(model.connection, (s) => s.state === 'connected');
  const load = useStore(model.load);
  const workspace = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === model.workspaceId.get()) ?? null);
  const [seenProblems, setSeenProblems] = useState<string | null>(null);
  // The person's own Settings show no workspace: what is said about one waits until it is on screen again.
  const own = useStore(ui, (s) => s.view === 'settings');
  if (c.state === 'connected' && own) return null;
  if (c.state === 'connected' && machine !== null && !linked) return <LinkBanner />;
  if (c.state === 'connected') {
    if (load.state !== 'error' && workspace?.damaged) {
      return (
        <div className="banner banner-error banner-warn" role="alert">
          <strong>{t('workspace.damagedTitle', { name: workspace.name })}</strong>
          <span>{t('workspace.damagedBody', { what: workspace.damaged })}</span>
          <RemoveWorkspaceButton workspace={workspace} />
        </div>
      );
    }
    // This computer was taken out of the workspace, or the workspace ended: say so, with the way to clear it.
    if (load.state !== 'error' && workspace?.gone) {
      const ended = workspace.gone === 'ended';
      return (
        <div className="banner banner-warn" role="status">
          <strong>{t(ended ? 'workspace.goneEndedTitle' : 'workspace.goneRemovedTitle', { name: workspace.name })}</strong>
          <span>{t(ended ? 'workspace.goneEndedBody' : 'workspace.goneRemovedBody')}</span>
          <RemoveWorkspaceButton workspace={workspace} />
        </div>
      );
    }
    // Its owner's plan does not share it now: said to the others without the reason, which is the owner's.
    if (load.state !== 'error' && workspace?.unshared) {
      return (
        <div className="banner banner-warn" role="status">
          <strong>{t('plan.guestTitle', { name: workspace.name })}</strong>
          <span>{t('plan.guestBody')}</span>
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
  const text =
    c.state === 'connecting'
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
  const { local, model, machine } = useApp();
  const t = useT();
  const account = useStore(local.status, (s) => s?.account ?? null);
  // Another computer of the account without a workspace: the same cards, said to be about that computer.
  const shownName = useStore(model.status, (s) => s?.machine_name ?? '');
  const remote = machine !== null;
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
      <h1>{remote ? t('onboard.titleOn', { name: shownName }) : t('onboard.title')}</h1>
      <p className="section-lead">{remote ? t('onboard.leadOn', { name: shownName }) : t('onboard.lead')}</p>
      {!remote && <OtherComputersCard />}
      {!account && (
        <div className="onboard-card">
          <AccountSection />
        </div>
      )}
      <div className="onboard-grid">
        <div className="onboard-card">
          <h3 className="section-title">{t('onboard.createTitle')}</h3>
          <p className="section-lead">{remote ? t('onboard.createLeadOn', { name: shownName }) : t('onboard.createLead')}</p>
          <form className="form" onSubmit={create}>
            <Field label={t('onboard.folder')} hint={remote ? t('onboard.folderHintOn', { name: shownName }) : t('onboard.folderHint', { example: examplePath() })}>
              {(id, d) => <TextInput id={id} aria-describedby={d} value={folder} onChange={(e) => setFolder(e.target.value)} />}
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
  const { model, ui } = useApp();
  const go = useNavigation();
  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      const id = matchShortcut(event);
      if (!id) return;
      event.preventDefault();
      // Without a workspace only Settings and the welcome page are there.
      if (model.workspaceId.get() === null && id !== 'settings' && id !== 'terminals') return;
      // As the top bar's buttons: the second press of Code or Settings goes back.
      if (id === 'code') return go.code();
      if (id === 'settings') return go.settings();
      ui.set((s) => {
        switch (id) {
          case 'newSession':
            return { ...s, newSession: { open: true, machine: null } };
          case 'terminals':
            return { ...s, view: 'terminals' };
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
            // The shortcut is explicit: its terminal takes the keyboard even from a field (below).
            return focusPane(s, Number(id.slice(4)) - 1, { keyboard: false });
        }
      });
      if (id.startsWith('pane')) {
        requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-pane="${ui.get().focused}"] .xterm-helper-textarea`)?.focus());
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [model, ui, go]);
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

/**
 * The panes of each workspace survive a restart of the app: when a workspace is loaded, the panes remembered for it
 * come back for the sessions that still run; from then on every change of its panes is remembered.
 */
export function usePaneMemory(): void {
  const { model, ui } = useApp();
  const { browser } = useWeb();
  const ready = useStore(model.load, (l) => l.state === 'ready');
  const workspaceId = useStore(model.workspaceId);
  // This machine's list is there: the workspace's sessions were listed (a switch of workspace empties them first).
  const listed = useStore(model.sessions, (all) => {
    const me = model.thisMachine();
    if (me === null || !(me in all)) return false;
    // A browser's panes are all of other computers: their lists come as their channels open.
    const ws = model.workspaceId.get();
    return !browser || !ws || (readPanes(ws)?.panes ?? []).every((p) => p.machine in all);
  });
  // The person opened a terminal before that: their panes are the ones to keep.
  const opened = useStore(ui, (s) => s.panes.length > 0);
  const restored = useRef<string | null>(null);
  useEffect(() => {
    if (!ready || !workspaceId || restored.current === workspaceId) return;
    if (browser && opened && !listed) {
      restored.current = workspaceId;
      writePanes(workspaceId, savedPanesOf(ui.get()));
      return;
    }
    if (!listed) return;
    restored.current = workspaceId;
    const sessions = model.sessions.get();
    ui.set((s) => restorePanes(s, readPanes(workspaceId), (ref) => (sessions[ref.machine] ?? []).some((x) => x.id === ref.session && x.status !== 'exited')));
  }, [ready, listed, opened, browser, workspaceId, model, ui]);
  useEffect(() => {
    let last = ui.get();
    return ui.subscribe(() => {
      const now = ui.get();
      const changed = now.panes !== last.panes || now.focused !== last.focused;
      last = now;
      const ws = model.workspaceId.get();
      // Only once the workspace's own panes are back, so its memory is never written over by the empty start.
      if (changed && ws && restored.current === ws) writePanes(ws, savedPanesOf(now));
    });
  }, [model, ui]);
}

/** How often `status` is asked again while the workspace shows Offline, and while it shows Online. */
export const STATUS_POLL_MS = { offline: 3_000, online: 30_000 } as const;

/**
 * Whether this computer reaches the relay (the sidebar's Online/Offline) is in `status`, and no event says when it
 * changes: a new workspace is still connecting when its first `status` is read. Ask again, often while it says
 * Offline, now and then while it says Online. Without a workspace, ask often too: one made outside this window
 * (`smurg workspace create` or `smurg join` in a terminal) is in no event either, and the window would stay on
 * its welcome page (seen while staging the site's recording, 0.8.3).
 */
export function useStatusWatch(): void {
  const { model } = useApp();
  const connected = useStore(model.connection, (c) => c.state === 'connected');
  const workspaceId = useStore(model.workspaceId);
  const online = useStore(model.status, (s) => s?.workspaces.find((w) => w.id === workspaceId)?.online ?? null);
  const often = online === false || workspaceId === null;
  useInterval(() => void model.refreshStatus(), connected && (online !== null || workspaceId === null) ? (often ? STATUS_POLL_MS.offline : STATUS_POLL_MS.online) : null);
}
