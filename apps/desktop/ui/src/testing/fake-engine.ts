// A stand-in for Monaco in jsdom tests (vi.mock('../editor/monaco-setup.ts')): a <textarea> bound to the Y.Text both
// ways, read-only like the real editor, with the read-only message as a data attribute.
import * as Y from 'yjs';
import type { EditorEngine } from '../editor/engine.ts';

export const fakeEngine: EditorEngine = {
  create(container, options) {
    const area = document.createElement('textarea');
    area.setAttribute('aria-label', options.ariaLabel);
    area.dataset['language'] = options.language;
    area.value = options.text.toString();
    area.readOnly = true;
    const observer = (): void => {
      area.value = options.text.toString();
    };
    options.text.observe(observer);
    area.addEventListener('input', () => {
      if (area.readOnly) return;
      const doc = options.text.doc as Y.Doc;
      doc.transact(() => {
        options.text.delete(0, options.text.length);
        options.text.insert(0, area.value);
      }, 'fake-editor');
    });
    container.appendChild(area);
    return {
      setReadOnly(readOnly, message) {
        area.readOnly = readOnly;
        if (message) area.dataset['message'] = message;
        else delete area.dataset['message'];
      },
      setTheme() {},
      focus() {
        area.focus();
      },
      dispose() {
        options.text.unobserve(observer);
        area.remove();
      },
    };
  },
};
