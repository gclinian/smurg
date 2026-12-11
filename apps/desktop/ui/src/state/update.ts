// Whether a newer smurg exists. The desktop shell asks the smurg it carries (`check_update`); the app asks about 10 s
// after it started and then every 24 h, unless the person turned the automatic check off. A version the person put
// off with "Later" is not shown again; the next one is.
import { toTransportError, type Transport, type UpdateInfo } from '../api/transport.ts';
import { createStore } from './store.ts';

export const UPDATE_CHECK_MS = { first: 10_000, every: 24 * 60 * 60 * 1000 } as const;

const AUTO_KEY = 'smurg.updateCheck';
const LATER_KEY = 'smurg.updateLater';

export interface UpdateCheck {
  readonly checking: boolean;
  /** The last answer. */
  readonly info: UpdateInfo | null;
  /** Why the last check failed (the answer before it stays in `info`). */
  readonly error: string | null;
}

function read(key: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

function write(key: string, value: string | null): void {
  try {
    if (value === null) globalThis.localStorage?.removeItem(key);
    else globalThis.localStorage?.setItem(key, value);
  } catch {
    // storage unavailable
  }
}

/** The desktop app's version, once the shell said it (null outside the app). */
export const appVersion = createStore<string | null>(null);
export const updateCheck = createStore<UpdateCheck>({ checking: false, info: null, error: null });
/** "Check for new versions automatically" (on unless turned off). */
export const autoUpdateCheck = createStore<boolean>(read(AUTO_KEY) !== 'off');
/** The version the person put off with "Later". */
export const laterVersion = createStore<string | null>(read(LATER_KEY));
/** The version whose download was opened in this run of the app (the banner then says what to do next). */
export const downloadOpened = createStore<string | null>(null);

export function setAutoUpdateCheck(on: boolean): void {
  write(AUTO_KEY, on ? null : 'off');
  autoUpdateCheck.set(on);
}

export function putOff(version: string): void {
  write(LATER_KEY, version);
  laterVersion.set(version);
}

/** Asks once; a check that runs already is not started twice. */
export async function checkForUpdate(transport: Transport): Promise<void> {
  if (updateCheck.get().checking) return;
  updateCheck.set((s) => ({ ...s, checking: true }));
  try {
    const info = await transport.checkUpdate();
    updateCheck.set({ checking: false, info, error: null });
  } catch (error) {
    updateCheck.set((s) => ({ ...s, checking: false, error: toTransportError(error).message }));
  }
}

/** `X.Y.Z` as three numbers (a suffix such as `-mock` or `-rc.1` after them is ignored); null otherwise. */
export function parseVersion(version: string): readonly [number, number, number] | null {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(version);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

/** True when `a` is a lower version than `b` (false when either cannot be read). */
export function isOlder(a: string, b: string): boolean {
  const x = parseVersion(a);
  const y = parseVersion(b);
  if (!x || !y) return false;
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return (x[i] as number) < (y[i] as number);
  return false;
}

/** How the downloaded app is installed, from its download address. */
export type InstallKind = 'dmg' | 'deb' | 'appimage' | 'other';

export function installKind(download: string): InstallKind {
  if (download.endsWith('.dmg')) return 'dmg';
  if (download.endsWith('.deb')) return 'deb';
  if (download.endsWith('.AppImage')) return 'appimage';
  return 'other';
}

/** Back to the start (tests). */
export function resetUpdateState(): void {
  appVersion.set(null);
  updateCheck.set({ checking: false, info: null, error: null });
  autoUpdateCheck.set(read(AUTO_KEY) !== 'off');
  laterVersion.set(read(LATER_KEY));
  downloadOpened.set(null);
}
