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

/** The kept workspace, once. */
export function takeJoin(): string | null {
  const found = sessionStorage.getItem(KEPT);
  sessionStorage.removeItem(KEPT);
  return found;
}
