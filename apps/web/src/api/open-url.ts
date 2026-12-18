// Opens a web address in the person's browser. In the desktop app through the shell's `open_url` command (the
// webview has no opener of its own); in a browser (dev mode, the bridge) with window.open. Only http(s) addresses.
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { inTauri } from './tauri-transport.ts';

export type InvokeFn = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

export function isWebAddress(url: string): boolean {
  try {
    const u = new URL(url);
    return (u.protocol === 'https:' || u.protocol === 'http:') && u.hostname.length > 0;
  } catch {
    return false;
  }
}

/** Resolves when the address was handed to the browser; rejects with the reason otherwise. */
export async function openUrl(url: string, env: { tauri?: boolean; invoke?: InvokeFn; open?: (url: string) => unknown } = {}): Promise<void> {
  if (!isWebAddress(url)) throw new Error(`not a web address: ${url}`);
  if (env.tauri ?? inTauri()) {
    await (env.invoke ?? ((command, args) => tauriInvoke(command, args)))('open_url', { url });
    return;
  }
  const opened = (env.open ?? ((u: string) => window.open(u, '_blank', 'noopener')))(url);
  // With noopener, window.open returns null even when it opened the page: nothing to check there.
  void opened;
}
