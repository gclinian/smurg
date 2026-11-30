// Keyboard access to the main actions. All use Ctrl+Shift (Cmd+Shift on macOS), which terminal programs leave
// alone, so they work while a terminal has focus (TerminalPane lets them through to the window).
import type { Key } from '../i18n/i18n.ts';

export type ShortcutId = 'newSession' | 'inbox' | 'mail' | 'tasks' | 'code' | 'terminals' | 'settings' | 'closePane' | 'pane1' | 'pane2' | 'pane3' | 'pane4';

export interface Shortcut {
  readonly id: ShortcutId;
  /** KeyboardEvent.code */
  readonly code: string;
  readonly label: Key;
}

export const SHORTCUTS: readonly Shortcut[] = [
  { id: 'newSession', code: 'KeyN', label: 'shortcut.newSession' },
  { id: 'terminals', code: 'KeyT', label: 'shortcut.terminals' },
  { id: 'inbox', code: 'KeyI', label: 'shortcut.inbox' },
  { id: 'mail', code: 'KeyM', label: 'shortcut.mail' },
  { id: 'tasks', code: 'KeyK', label: 'shortcut.tasks' },
  { id: 'code', code: 'KeyE', label: 'shortcut.code' },
  { id: 'settings', code: 'Comma', label: 'shortcut.settings' },
  { id: 'closePane', code: 'KeyW', label: 'shortcut.closePane' },
  { id: 'pane1', code: 'Digit1', label: 'shortcut.pane1' },
  { id: 'pane2', code: 'Digit2', label: 'shortcut.pane2' },
  { id: 'pane3', code: 'Digit3', label: 'shortcut.pane3' },
  { id: 'pane4', code: 'Digit4', label: 'shortcut.pane4' },
];

export const isMac = (): boolean => typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

export function matchShortcut(event: Pick<KeyboardEvent, 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'code'>): ShortcutId | null {
  const mod = isMac() ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
  if (!mod || !event.shiftKey || event.altKey) return null;
  return SHORTCUTS.find((s) => s.code === event.code)?.id ?? null;
}

export function isAppShortcut(event: KeyboardEvent): boolean {
  return matchShortcut(event) !== null;
}

export function shortcutText(code: string): string {
  const key = code.startsWith('Key') ? code.slice(3) : code.startsWith('Digit') ? code.slice(5) : code === 'Comma' ? ',' : code;
  return isMac() ? `⌘⇧${key}` : `Ctrl+Shift+${key}`;
}
