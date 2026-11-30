// The webview's own right-click menu (Look Up, Translate, Search with Google, Reload, Inspect …) has nothing of smurg
// in it, so it is suppressed, except where a person needs it to cut, copy and paste: a text field, the shared editor
// (Monaco), a terminal with selected text (xterm.js puts the selection in its textarea for the menu's Copy), and
// text the person selected on the page (a mail body, a path).

/** The terminal element of a pane marks this while it has selected text (TerminalPane). */
export const TERMINAL_SELECTION_ATTR = 'data-has-selection';

export function allowsNativeMenu(target: EventTarget | null, selection: Selection | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target.closest(`[${TERMINAL_SELECTION_ATTR}="true"]`)) return true;
  if (target.closest('.xterm')) return false;
  if (target.closest('.monaco-editor')) return true;
  const field = target.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]');
  if (field && !(field instanceof HTMLInputElement && ['button', 'checkbox', 'radio', 'submit', 'reset'].includes(field.type))) return true;
  if (selection && !selection.isCollapsed && selection.toString().trim() !== '') {
    for (let i = 0; i < selection.rangeCount; i++) if (selection.getRangeAt(i).intersectsNode(target)) return true;
  }
  return false;
}

/** Installs the rule on a document; returns the undo. */
export function suppressNativeMenu(doc: Document): () => void {
  const onMenu = (event: MouseEvent): void => {
    if (!allowsNativeMenu(event.target, doc.getSelection())) event.preventDefault();
  };
  doc.addEventListener('contextmenu', onMenu);
  return () => doc.removeEventListener('contextmenu', onMenu);
}
