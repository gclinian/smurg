// Opens a web address in a new tab. Only http(s) addresses.

export function isWebAddress(url: string): boolean {
  try {
    const u = new URL(url);
    return (u.protocol === 'https:' || u.protocol === 'http:') && u.hostname.length > 0;
  } catch {
    return false;
  }
}

/** Resolves when the address was handed to the browser; rejects with the reason otherwise. */
export async function openUrl(url: string, env: { open?: (url: string) => unknown } = {}): Promise<void> {
  if (!isWebAddress(url)) throw new Error(`not a web address: ${url}`);
  // With noopener, window.open returns null even when it opened the page: nothing to check there.
  (env.open ?? ((u: string) => window.open(u, '_blank', 'noopener')))(url);
}
