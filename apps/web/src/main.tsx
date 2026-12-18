// Must stay the first import: it freezes Object.prototype before any other module of the page runs (harden.ts).
import './harden-boot.ts';
import { StrictMode, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { createTransport } from './api/create-transport.ts';
import { App } from './app/App.tsx';
import { ViewsProvider } from './app/context.tsx';
import type { HostTransport, Transport } from './api/transport.ts';
import { setLocaleChoice, localeChoice, setOverlay, t } from './i18n/i18n.ts';
import { setAltShift } from './app/shortcuts.ts';
import { terminalFontReady } from './terminal/fonts.ts';
import { Login } from './web/Login.tsx';
import { webWords } from './web/words.ts';
import { ComputerViews } from './state/computers.ts';
import { AppModel } from './state/model.ts';
import { watchSystemTheme } from './state/prefs.ts';
import '@fontsource-variable/inter/wght.css';
import '@fontsource-variable/jetbrains-mono/wght.css';
import './styles/tokens.css';
import './styles/base.css';
import './styles/components.css';

setLocaleChoice(localeChoice.get());
watchSystemTheme();

const root = createRoot(document.getElementById('root') as HTMLElement);

/** The login screen asked for by the address of a development page; null otherwise. */
function previewOf(location: Location): 'login' | 'signup' | null {
  const what = new URLSearchParams(location.search).get('mock');
  return what === 'login' || what === 'signup' ? what : null;
}

/** The app on a transport: this computer's own daemon, or the hosted page's own core. */
function appOn(transport: Transport): ReactNode {
  // The window may show another computer of the account through it (state/computers.ts).
  const local = new AppModel(transport, { local: true });
  local.start();
  const host = 'onViaEvent' in transport ? (transport as HostTransport) : null;
  const views = new ComputerViews(local, host, { patient: transport.kind === 'web' });
  views.restore();
  const openLink = (url: string): void => void window.open(url, '_blank', 'noopener,noreferrer');
  return (
    <ViewsProvider views={views} openLink={openLink}>
      <App />
    </ViewsProvider>
  );
}

if (import.meta.env.MODE === 'web') {
  // Not awaited here: its chunk imports this one, which would wait for itself.
  void import('./web/boot.tsx').then(({ startWeb }) => startWeb(root, appOn));
} else if (previewOf(window.location) !== null) {
  // `?mock=login`, `?mock=signup`: the hosted page's login as it looks, with no relay behind it (development).
  setOverlay(webWords);
  root.render(
    <StrictMode>
      <Login relay="https://relay.smurg.ai" joining={false} signup={previewOf(window.location) === 'signup'} />
    </StrictMode>,
  );
} else {
  const [choice] = await Promise.all([createTransport(window.location, import.meta.env), terminalFontReady()]);
  if (choice.transport?.kind === 'web') {
    setOverlay(webWords);
    setAltShift(true);
  }
  root.render(
    <StrictMode>
      {choice.transport ? (
        appOn(choice.transport)
      ) : (
        <main className="no-bridge">
          <h1>{t('nobridge.title')}</h1>
          <p>{t('nobridge.body')}</p>
          <pre className="card-text">{'smurg daemon --ui-bridge 7777\npnpm --filter @smurg/web dev   # then open  http://localhost:5174/?bridge=7777&token=<run/owner.token>\npnpm --filter @smurg/web dev:mock'}</pre>
        </main>
      )}
    </StrictMode>,
  );
}
