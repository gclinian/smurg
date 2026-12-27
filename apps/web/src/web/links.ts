// The addresses of the hosted page that bring a person to a workspace: `/?code=ABCD-EFGH` (what the owner shares) and
// `/join/<ws_…>#k=…&s=…` (an invite link; the relay sends browsers here). Read once at the start, kept over the trip
// to the login, and taken out of the address bar. The part after `#` is a secret: it is never sent anywhere.
const KEPT = 'smurg.pendingJoin';

/** What `join.start` takes, from an address of the page; null when it names no workspace. */
export function joinFromAddress(address: string, relay: string): string | null {
  const url = new URL(address);
  if (/^\/join\/ws_[A-Za-z0-9_-]{22}\/?$/.test(url.pathname)) return url.hash.length > 1 ? `${relay}${url.pathname}${url.hash}` : url.pathname.split('/')[2] ?? null;
  const code = url.searchParams.get('code')?.trim();
  return code && /^[A-Za-z0-9_-]{1,64}$/.test(code) ? code : null;
}

/** Takes the workspace out of the address bar and keeps it for after the login (this tab only). */
export function keepJoin(relay: string): void {
  const found = joinFromAddress(window.location.href, relay);
  if (found === null) return;
  sessionStorage.setItem(KEPT, found);
  const url = new URL(window.location.href);
  url.searchParams.delete('code');
  window.history.replaceState(null, '', `/${url.search}`);
}

const KEPT_PLAN = 'smurg.pendingPlan';

/** What the page's address says about the plan: `?plan` (a mail, `smurg plan`), `?plan=paid` (back from paying). */
export function planFromAddress(address: string): 'show' | 'paid' | null {
  const plan = new URL(address).searchParams.get('plan');
  return plan === null ? null : plan === 'paid' ? 'paid' : 'show';
}

/**
 * Takes the plan out of the address bar and keeps it for after the login (this tab only). The payment service adds a
 * token of the customer to the address it sends people back to: it goes at once, unread.
 */
export function keepPlan(): void {
  const url = new URL(window.location.href);
  const found = planFromAddress(url.href);
  if (found !== null) sessionStorage.setItem(KEPT_PLAN, found);
  if (found === null && !url.searchParams.has('customer_session_token')) return;
  for (const name of ['plan', 'customer_session_token', 'checkout_id']) url.searchParams.delete(name);
  window.history.replaceState(null, '', `${url.pathname}${url.search.replace(/=(?=&|$)/g, '')}${url.hash}`);
}

export function takePlan(): 'show' | 'paid' | null {
  const found = sessionStorage.getItem(KEPT_PLAN);
  sessionStorage.removeItem(KEPT_PLAN);
  return found === 'show' || found === 'paid' ? found : null;
}

/** The kept workspace, once. */
export function takeJoin(): string | null {
  const found = sessionStorage.getItem(KEPT);
  sessionStorage.removeItem(KEPT);
  return found;
}
