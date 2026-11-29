// The editor widget behind the shared editor, as an interface: Monaco (editor/monaco-setup.ts, loaded on first use
// with a dynamic import, so it is its own chunk) in the app, a plain stand-in in the tests (jsdom has no layout for
// Monaco). The widget is bound to the document's Y.Text and the provider's awareness (y-monaco).
import type { Awareness } from 'y-protocols/awareness';
import type * as Y from 'yjs';
import type { Theme } from '../state/prefs.ts';
import type { MonacoLanguage } from './language.ts';

export interface EditorOptions {
  readonly text: Y.Text;
  readonly awareness: Awareness;
  readonly path: string;
  readonly language: MonacoLanguage;
  readonly theme: Theme;
  readonly ariaLabel: string;
}

export interface EditorHandle {
  /** `message` is what the editor says when someone types into a read-only editor. */
  setReadOnly(readOnly: boolean, message: string | null): void;
  setTheme(theme: Theme): void;
  focus(): void;
  dispose(): void;
}

export interface EditorEngine {
  create(container: HTMLElement, options: EditorOptions): EditorHandle;
}

let loading: Promise<EditorEngine> | null = null;

/** Monaco, loaded once. A failed load (a missing chunk) is retried on the next call. */
export function loadEngine(): Promise<EditorEngine> {
  loading ??= import('./monaco-setup.ts').then(
    (module) => module.engine,
    (error: unknown) => {
      loading = null;
      throw error;
    },
  );
  return loading;
}
