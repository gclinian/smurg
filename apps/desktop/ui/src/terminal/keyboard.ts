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
