// The webview's own right-click menu (Look Up, Translate, Search with Google, Reload, Inspect …) has nothing of smurg
// in it, so it is suppressed, except where a person needs it to cut, copy and paste: a text field, the shared editor
// (Monaco), a terminal with selected text (xterm.js puts the selection in its textarea for the menu's Copy), and a
// content area (SELECTABLE_CONTENT) in which the person selected text.
//
// The decision is by where the right click is, not by "something is selected somewhere": WebKit selects the word
// under a right click before the menu opens, so the interface's own chrome (sidebar, top bar, pane headers, buttons,
// labels) cannot be selected at all (styles/base.css), and only the content areas below can.

/** The terminal element of a pane marks this while it has selected text (TerminalPane). */
export const TERMINAL_SELECTION_ATTR = 'data-has-selection';

/**
 * Text a person may want to copy: mail and inbox bodies, task specs and results, ids, fingerprints, paths and
 * addresses (`.mono`), error texts, the invite link, the login address and a registered session’s conversation
 * (`.transcript-text`). styles/base.css makes exactly these selectable again (a test compares the two lists).
 */
export const SELECTABLE_CONTENT = [
  'pre',
  'code',
  '.mono',
  '.card-text',
  '.card-lead',
  '.card-meta',
  '.message-body',
  '.message-notice',
  '.message-from',
  '.message-to',
  '.transcript-text',
  '.copy-text',
  '.login-code-value',
  '.facts dd',
  '.form-error',
  '.field-error',
  '.panel-error',
  '.banner-detail',
  '.banner-list',
] as const;

const SELECTOR = SELECTABLE_CONTENT.join(', ');

export function allowsNativeMenu(target: EventTarget | null, selection: Selection | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target.closest(`[${TERMINAL_SELECTION_ATTR}="true"]`)) return true;
  if (target.closest('.xterm')) return false;
  if (target.closest('.monaco-editor')) return true;
  const field = target.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"]');
  if (field) return !(field instanceof HTMLInputElement && ['button', 'checkbox', 'radio', 'submit', 'reset'].includes(field.type));
  // A content area with text selected in it (not elsewhere on the page).
  const content = target.closest(SELECTOR);
  if (!content || !selection || selection.isCollapsed || selection.toString().trim() === '') return false;
  for (let i = 0; i < selection.rangeCount; i++) if (selection.getRangeAt(i).intersectsNode(content)) return true;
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
