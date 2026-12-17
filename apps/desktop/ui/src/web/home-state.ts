// The hosted page's home: whether it is shown over the workspace, and the workspace the page's address named.
import { createStore } from '../state/store.ts';

/** The person went to the home page while a workspace is open. */
export const homeOpen = createStore(false);
/** A code, a workspace id or an invite link the page was opened with: asked for as soon as the app runs. */
export const pendingJoin = createStore<string | null>(null);
