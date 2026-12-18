// The hosted page's home: whether it is shown over the workspace, and the workspace the page's address named.
import { createStore } from '../state/store.ts';

/** The person went to the home page while a workspace is open. */
export const homeOpen = createStore(false);
/** A code, a workspace id or an invite link the page was opened with: asked for as soon as the app runs. */
export const pendingJoin = createStore<string | null>(null);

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
