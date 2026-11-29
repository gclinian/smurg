// The look: light or dark follows the system unless the person picked one. The choice sets `data-theme` on <html>
// (styles/tokens.css) and the terminals' palette.
import { createStore, useStore } from './store.ts';

export type ThemeChoice = 'system' | 'light' | 'dark';
export type Theme = 'light' | 'dark';

const STORAGE_KEY = 'smurg.theme';

function stored(): ThemeChoice {
  try {
    const value = globalThis.localStorage?.getItem(STORAGE_KEY);
    return value === 'light' || value === 'dark' ? value : 'system';
  } catch {
    return 'system';
  }
}

const media = (): MediaQueryList | null =>
  typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia('(prefers-color-scheme: dark)') : null;

export const themeChoice = createStore<ThemeChoice>(stored());
export const theme = createStore<Theme>(resolve(themeChoice.get()));

function resolve(choice: ThemeChoice): Theme {
  if (choice !== 'system') return choice;
  return media()?.matches ? 'dark' : 'light';
}

function apply(): void {
  theme.set(resolve(themeChoice.get()));
  if (typeof document === 'undefined') return;
  const choice = themeChoice.get();
  if (choice === 'system') document.documentElement.removeAttribute('data-theme');
  else document.documentElement.setAttribute('data-theme', choice);
}

export function setThemeChoice(choice: ThemeChoice): void {
  try {
    if (choice === 'system') globalThis.localStorage?.removeItem(STORAGE_KEY);
    else globalThis.localStorage?.setItem(STORAGE_KEY, choice);
  } catch {
    // storage unavailable
  }
  themeChoice.set(choice);
  apply();
}

/** Follows the system setting while the choice is `system`. */
export function watchSystemTheme(): () => void {
  apply();
  const query = media();
  if (!query) return () => {};
  const onChange = (): void => apply();
  query.addEventListener('change', onChange);
  return () => query.removeEventListener('change', onChange);
}

export function useTheme(): Theme {
  return useStore(theme);
}
