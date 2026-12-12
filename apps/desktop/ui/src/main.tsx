// Must stay the first import: it freezes Object.prototype before any other module of the page runs (harden.ts).
import './harden-boot.ts';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { createTransport } from './api/create-transport.ts';
import { inTauri } from './api/tauri-transport.ts';
import { App } from './app/App.tsx';
import { ViewsProvider } from './app/context.tsx';
import type { HostTransport } from './api/transport.ts';
import { copyText } from './screens/settings/Settings.tsx';
import { setLocaleChoice, localeChoice, t } from './i18n/i18n.ts';
import { ComputerViews } from './state/computers.ts';
import { AppModel } from './state/model.ts';
import { notify } from './state/notices.ts';
import { watchSystemTheme } from './state/prefs.ts';
import './styles/tokens.css';
import './styles/base.css';
import './styles/components.css';

setLocaleChoice(localeChoice.get());
watchSystemTheme();

const root = createRoot(document.getElementById('root') as HTMLElement);
const choice = await createTransport(window.location, import.meta.env);

if (!choice.transport) {
  root.render(
    <StrictMode>
      <main className="no-bridge">
        <h1>{t('nobridge.title')}</h1>
        <p>{t('nobridge.body')}</p>
        <pre className="card-text">{'smurg daemon --ui-bridge 7777\npnpm --filter @smurg/desktop-ui dev   # then open  http://localhost:5174/?bridge=7777&token=<run/owner.token>\npnpm --filter @smurg/desktop-ui dev:mock'}</pre>
      </main>
    </StrictMode>,
  );
} else {
  // This computer's own daemon; the window may show another computer of the account through it (state/computers.ts).
  const local = new AppModel(choice.transport, { local: true });
  local.start();
  const host = 'onViaEvent' in choice.transport ? (choice.transport as HostTransport) : null;
  const views = new ComputerViews(local, host);
  views.restore();
  // No opener is exposed to the Tauri webview (tight capabilities): a link from a terminal is copied instead.
  const openLink = (url: string): void => {
    if (inTauri()) void copyText(url).then((ok) => notify(ok ? t('common.linkCopied', { url }) : t('common.copyFailed'), ok ? 'info' : 'error'));
    else window.open(url, '_blank', 'noopener,noreferrer');
  };
  root.render(
    <StrictMode>
      <ViewsProvider views={views} openLink={openLink}>
        <App />
      </ViewsProvider>
    </StrictMode>,
  );
}
