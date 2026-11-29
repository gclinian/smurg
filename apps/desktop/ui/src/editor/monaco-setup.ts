// Monaco for the shared editor. HEAVY: reached only through `loadEngine()` in editor/engine.ts (a dynamic import),
// so the terminal-first start of the app never loads it. Verified on monaco-editor 0.57.0 + Vite 8.3.1 (the legacy
// web app's pins, apps/web/src/lib/monaco.ts):
//  - the tree-shakeable entry points of monaco >= 0.56: the editor core, its editor features, and the Monarch
//    tokenizers of the languages in editor/language.ts only (each its own lazy chunk); no language-service workers
//    (the TypeScript worker alone is 6.8 MB and IntelliSense is not a goal);
//  - the base editor worker is still required (diffing, links, word ranges): a real worker file of the app's own
//    origin (`?worker`, emitted as its own asset), which the Tauri CSP allows with `worker-src 'self'`, no blob:;
//  - y-monaco 0.1.6 deep-imports monaco-editor/esm/vs/editor/editor.api.js: vite.config.ts maps it onto the module
//    imported here, so there is one Monaco instance;
//  - unicodeHighlight allows zh-hant / zh-hans (full-width punctuation would get a warning box otherwise);
//  - unusualLineTerminators 'off' (the default asks with window.confirm on every client and rewrites the file);
//  - the model's end of line is LF, like the Y.Text (a CRLF model would diverge from it).
import * as monaco from 'monaco-editor/editor';
import 'monaco-editor/features/register.all';
import 'monaco-editor/languages/definitions/typescript/register';
import 'monaco-editor/languages/definitions/javascript/register';
import 'monaco-editor/languages/definitions/css/register';
import 'monaco-editor/languages/definitions/scss/register';
import 'monaco-editor/languages/definitions/less/register';
import 'monaco-editor/languages/definitions/html/register';
import 'monaco-editor/languages/definitions/xml/register';
import 'monaco-editor/languages/definitions/markdown/register';
import 'monaco-editor/languages/definitions/yaml/register';
import 'monaco-editor/languages/definitions/ini/register';
import 'monaco-editor/languages/definitions/python/register';
import 'monaco-editor/languages/definitions/rust/register';
import 'monaco-editor/languages/definitions/go/register';
import 'monaco-editor/languages/definitions/shell/register';
import 'monaco-editor/languages/definitions/dockerfile/register';
import 'monaco-editor/languages/definitions/sql/register';
import 'monaco-editor/languages/definitions/java/register';
import 'monaco-editor/languages/definitions/kotlin/register';
import 'monaco-editor/languages/definitions/swift/register';
import 'monaco-editor/languages/definitions/cpp/register';
import 'monaco-editor/languages/definitions/csharp/register';
import 'monaco-editor/languages/definitions/ruby/register';
import 'monaco-editor/languages/definitions/php/register';
import EditorWorker from 'monaco-editor/editor/editor.worker?worker';
import { MonacoBinding } from 'y-monaco';
import type { EditorEngine, EditorHandle } from './engine.ts';

self.MonacoEnvironment = {
  getWorker(): Worker {
    return new EditorWorker();
  },
};

let themesDefined = false;

/** Monaco themes matching styles/tokens.css (Monaco cannot read CSS variables). */
function defineThemes(): void {
  if (themesDefined) return;
  themesDefined = true;
  monaco.editor.defineTheme('smurg-dark', {
    base: 'vs-dark',
    inherit: true,
    rules: [],
    colors: {
      'editor.background': '#13161b',
      'editor.foreground': '#e4e1d8',
      'editorLineNumber.foreground': '#5d6573',
      'editorLineNumber.activeForeground': '#aaa69c',
      'editor.selectionBackground': '#e8a84a40',
      'editor.lineHighlightBackground': '#171a1f',
      'editorCursor.foreground': '#e8a84a',
      'editorWidget.background': '#1d2128',
      'editorWidget.border': '#2a2f38',
    },
  });
  monaco.editor.defineTheme('smurg-light', {
    base: 'vs',
    inherit: true,
    rules: [],
    colors: {
      'editor.background': '#fbfaf7',
      'editor.foreground': '#23262d',
      'editorLineNumber.foreground': '#80858f',
      'editorLineNumber.activeForeground': '#565b66',
      'editor.selectionBackground': '#a86a1233',
      'editor.lineHighlightBackground': '#f0ede6',
      'editorCursor.foreground': '#a86a12',
    },
  });
}

let modelCounter = 0;

export const engine: EditorEngine = {
  create(container, options): EditorHandle {
    defineThemes();
    const editor = monaco.editor.create(container, {
      readOnly: true,
      automaticLayout: true,
      fontFamily: "'JetBrains Mono', 'Cascadia Code', 'SF Mono', ui-monospace, Menlo, Consolas, 'Noto Sans Mono CJK TC', monospace",
      fontSize: 13,
      lineHeight: 20,
      minimap: { enabled: false },
      // Room above line 1 for a remote caret's name label.
      padding: { top: 14 },
      scrollBeyondLastLine: false,
      renderWhitespace: 'selection',
      unicodeHighlight: { allowedLocales: { 'zh-hant': true, 'zh-hans': true } },
      unusualLineTerminators: 'off',
      tabSize: 2,
      ariaLabel: options.ariaLabel,
      theme: options.theme === 'dark' ? 'smurg-dark' : 'smurg-light',
    });
    // A unique URI per editor: two tabs of one file name in two worktrees never share a model.
    const uri = monaco.Uri.from({ scheme: 'smurg', path: `/${++modelCounter}/${options.path}` });
    const model = monaco.editor.createModel('', options.language, uri);
    model.setEOL(monaco.editor.EndOfLineSequence.LF);
    editor.setModel(model);
    const binding = new MonacoBinding(options.text, model, new Set([editor]), options.awareness);
    return {
      setReadOnly(readOnly, message) {
        editor.updateOptions({ readOnly, readOnlyMessage: message === null ? undefined : { value: message } });
      },
      setTheme(theme) {
        monaco.editor.setTheme(theme === 'dark' ? 'smurg-dark' : 'smurg-light');
      },
      focus() {
        editor.focus();
      },
      dispose() {
        binding.destroy();
        editor.dispose();
        model.dispose();
      },
    };
  },
};
