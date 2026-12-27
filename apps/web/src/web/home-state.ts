// The hosted page's home: whether it is shown over the workspace, and the workspace the page's address named.
import { createStore } from '../state/store.ts';

/** The person went to the home page while a workspace is open. */
export const homeOpen = createStore(false);
/** A code, a workspace id or an invite link the page was opened with: asked for as soon as the app runs. */
export const pendingJoin = createStore<string | null>(null);

/** The page was opened for the plan: its tab opens as soon as the plan is known. */
export const pendingPlan = createStore<'show' | 'paid' | null>(null);

/** Settings was opened from the home page: closing it goes back there. */
let settingsOverHome = false;

/** Settings opens: the home page gives way to it, and is remembered when it was showing. */
export function leaveHomeForSettings(): void {
  settingsOverHome = homeOpen.get();
  homeOpen.set(false);
}

/** Settings closes: back to the home page when it was opened from there. */
export function backFromSettings(): void {
  if (settingsOverHome) homeOpen.set(true);
  settingsOverHome = false;
}

/** The person went somewhere by another way than closing Settings: nothing to go back to. */
export function forgetSettingsOrigin(): void {
  settingsOverHome = false;
}

const HAD_WORKSPACES_KEY = 'smurg.home.workspaces';

/**
 * This browser has listed a workspace on the home page before: "Create a workspace" then starts folded. (The
 * account's computers, and with them their workspaces, come in a moment after the page: without this the block
 * would open and fold again on every visit.)
 */
export function hadWorkspaces(): boolean {
  try {
    return globalThis.localStorage?.getItem(HAD_WORKSPACES_KEY) === '1';
  } catch {
    return false;
  }
}

export function rememberWorkspaces(): void {
  try {
    globalThis.localStorage?.setItem(HAD_WORKSPACES_KEY, '1');
  } catch {
    // storage unavailable: the block opens on each visit until a workspace is listed
  }
}
