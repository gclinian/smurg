// The start of the hosted page (`vite --mode web`): who is logged in at the relay, then the core in WebAssembly and
// the app on top of it, or the login.
import { StrictMode, type ReactNode } from 'react';
import type { Root } from 'react-dom/client';
import init, { WebNode } from 'smurg-web-core';
import { Login, OtherTab, Unreachable } from './Login.tsx';
import { keepJoin, keepPlan, takeJoin, takePlan } from './links.ts';
import { RelayPlan } from '../api/plan.ts';
import { startPlan } from '../state/plan.ts';
import { pendingJoin, pendingPlan } from './home-state.ts';
import { setAltShift } from '../app/shortcuts.ts';
import { setOverlay } from '../i18n/i18n.ts';
import { terminalFontReady } from '../terminal/fonts.ts';
import { WebTransport } from './web-transport.ts';
import { webWords } from './words.ts';

const KEPT = 'smurg.node.';

/** The relay: the one of the build. A page on this computer itself (development, tests) may name another. */
function relayOrigin(): string {
  const local = ['127.0.0.1', 'localhost'].includes(window.location.hostname);
  const asked = local ? new URLSearchParams(window.location.search).get('relay') : null;
  return new URL(asked ?? (import.meta.env['VITE_SMURG_RELAY'] as string | undefined) ?? 'https://relay.smurg.ai').origin;
}

interface Me {
  readonly user_id: string;
  readonly name: string;
  readonly email: string;
}

/** The account of the browser's login; null without one. Throws when the relay does not answer. */
async function whoAmI(relay: string): Promise<Me | null> {
  const response = await fetch(`${relay}/api/me`, { credentials: 'include', cache: 'no-store' });
  if (response.status === 401) return null;
  if (!response.ok) throw new Error(`the relay answered ${response.status}`);
  return (await response.json()) as Me;
}

export async function startWeb(root: Root, app: (transport: WebTransport) => ReactNode): Promise<void> {
  setOverlay(webWords);
  setAltShift(true);
  const relay = relayOrigin();
  keepPlan();
  keepJoin(relay);
  const show = (what: ReactNode): void => root.render(<StrictMode>{what}</StrictMode>);
  // The site's "Sign up" names the page with ?signup: the same login, said as making an account.
  const signup = new URLSearchParams(window.location.search).has('signup');
  const login = (): void => show(<Login relay={relay} joining={sessionStorage.getItem('smurg.pendingJoin') !== null} signup={signup} />);
  let me: Me | null;
  try {
    [me] = await Promise.all([whoAmI(relay), init(), terminalFontReady()]);
  } catch (error) {
    console.error('smurg:', error);
    show(<Unreachable onRetry={() => window.location.reload()} />);
    return;
  }
  if (!me) return login();
  const key = KEPT + me.user_id;
  const node = new WebNode(relay, me.user_id, me.name, me.email, localStorage.getItem(key) ?? undefined, Date.now());
  pendingJoin.set(takeJoin());
  pendingPlan.set(takePlan());
  const endPlan = startPlan(new RelayPlan(relay));
  const transport = new WebTransport({
    relay,
    node,
    save: (text) => localStorage.setItem(key, text),
    onLoggedOut: (asked) => {
      transport.close();
      endPlan();
      // The person logged out: the key and the workspaces go too, so the next one at this browser finds neither. A
      // login that only ran out keeps them.
      if (asked) localStorage.removeItem(key);
      login();
    },
    onReplaced: () => {
      transport.close();
      endPlan();
      show(<OtherTab onUseHere={() => window.location.reload()} />);
    },
  });
  show(app(transport));
}
