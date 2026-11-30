import { createStore } from '../state/store.ts';

// The rule: whenever the terminals view is showing, no dialog is open and the focus is not in a text field or the
// editor, the focused pane's terminal has the keyboard. TerminalPane applies it when the person opens or picks a
// session, when its pane appears (also when the panes come back at start), when the terminals view becomes the
// visible one, and when a dialog closes (returnKeyboard, called by ui/kit.tsx's Dialog), whatever its answer. App.tsx
// calls returnKeyboard too: when the window comes to the front, after a press of the mouse that selected no text, and
// when a drawer closes.

/** Counts the times the keyboard was handed back (see above): the focused, visible pane takes it. */
export const keyboardHome = createStore(0);

export function returnKeyboard(): void {
  keyboardHome.set((n) => n + 1);
}

// When a terminal may take the keyboard by itself (after the person opened or picked its session): not while a
// dialog is open, and not from a field the person is typing in (a text input, a select, the shared editor). Focus
// on a button, a link, the page itself or another terminal is taken over.

const FIELDS = new Set(['INPUT', 'TEXTAREA', 'SELECT']);

export function mayTakeKeyboard(doc: Document): boolean {
  if (doc.querySelector('dialog[open]')) return false;
  const active = doc.activeElement as HTMLElement | null;
  if (!active || active === doc.body || active === doc.documentElement) return true;
  // xterm.js reads the keyboard through a hidden textarea: another terminal hands it over.
  if (active.classList.contains('xterm-helper-textarea')) return true;
  if (active.closest('.monaco-editor')) return false;
  return !(FIELDS.has(active.tagName) || active.isContentEditable);
}
