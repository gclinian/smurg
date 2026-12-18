// xterm.js for session views (copied from the legacy web app's lib/xterm.ts and adapted).
//
// What a view must do:
//  - never answer terminal queries: the daemon's own vt100 screen is the terminal the program talks to; a view that
//    answered DA/DSR/DECRQM/… would type the answers into the session (and every viewer would);
//  - render at the PTY size the daemon reports; only this machine's own view asks for a PTY size
//    (session.resize), and every view scales the rendered terminal to fit (TerminalPane, TerminalSizing);
//  - apply a snapshot in stream order: reset and resize inside a write callback, then the bytes.
import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { Terminal, type ITerminalOptions, type ITheme } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { SCROLLBAR_GUTTER } from './terminal-fit.ts';

export type TerminalTheme = 'dark' | 'light';

// Matched to the app's tokens (styles/tokens.css): the terminal is the same ink as its frame.
export const TERMINAL_THEMES: Record<TerminalTheme, ITheme> = {
  dark: {
    background: '#0c0c0e',
    foreground: '#e7e7ea',
    cursor: '#f5b041',
    cursorAccent: '#0c0c0e',
    selectionBackground: '#f5b04140',
    black: '#1d2129',
    red: '#e5786d',
    green: '#9ac48a',
    yellow: '#e8c36a',
    blue: '#7fa7d9',
    magenta: '#c49ad6',
    cyan: '#7ec4c1',
    white: '#d8d4ca',
    brightBlack: '#5d6573',
    brightRed: '#f09a90',
    brightGreen: '#b5dba6',
    brightYellow: '#f3d68e',
    brightBlue: '#a3c2ea',
    brightMagenta: '#d9b8e6',
    brightCyan: '#a1dbd8',
    brightWhite: '#f4f1ea',
  },
  light: {
    background: '#ffffff',
    foreground: '#18181b',
    cursor: '#c2700a',
    cursorAccent: '#ffffff',
    selectionBackground: '#e8930c33',
    black: '#23262d',
    red: '#b3392f',
    green: '#3f7a32',
    yellow: '#8a6400',
    blue: '#2f5e9e',
    magenta: '#7d4a91',
    cyan: '#2a7572',
    white: '#d9d6cd',
    brightBlack: '#6b7280',
    brightRed: '#c9483d',
    brightGreen: '#4e9440',
    brightYellow: '#a47a00',
    brightBlue: '#3b73bd',
    brightMagenta: '#965aae',
    brightCyan: '#338f8b',
    brightWhite: '#f4f1ea',
  },
};

export const TERMINAL_DEFAULTS: ITerminalOptions = {
  // As --font-mono (styles/tokens.css). The page's own font is loaded before the first terminal opens (fonts.ts):
  // xterm.js measures its cells once, with the font that is there.
  fontFamily: "'JetBrains Mono Variable', 'JetBrains Mono', 'SF Mono', Menlo, 'Cascadia Mono', Consolas, 'DejaVu Sans Mono', 'Liberation Mono', 'Noto Sans Mono CJK TC', 'PingFang TC', monospace",
  fontSize: 13,
  lineHeight: 1.15,
  scrollback: 5000,
  // Unicode 11 widths (CJK, emoji) must match what Claude Code assumes; the addon needs the proposed API.
  allowProposedApi: true,
  convertEol: false,
  cursorBlink: false,
};

/** Stops this view from answering terminal queries (the legacy research's verified set). Returns a disposer. */
export function swallowTerminalQueries(term: Terminal): () => void {
  const parser = term.parser;
  const swallow = (): boolean => true;
  const disposables = [
    ...[undefined, '>', '='].map((prefix) => parser.registerCsiHandler(prefix === undefined ? { final: 'c' } : { prefix, final: 'c' }, swallow)),
    ...[undefined, '?'].map((prefix) => parser.registerCsiHandler(prefix === undefined ? { final: 'n' } : { prefix, final: 'n' }, swallow)),
    ...[undefined, '?'].map((prefix) =>
      parser.registerCsiHandler(prefix === undefined ? { intermediates: '$', final: 'p' } : { prefix, intermediates: '$', final: 'p' }, swallow),
    ),
    parser.registerCsiHandler({ final: 't' }, (params) => [11, 13, 14, 15, 16, 18, 19, 20, 21].includes(params[0] as number)),
    parser.registerDcsHandler({ intermediates: '$', final: 'q' }, swallow),
    ...[4, 10, 11, 12].map((id) => parser.registerOscHandler(id, (data) => data.split(';').includes('?'))),
  ];
  return () => {
    for (const disposable of disposables) disposable.dispose();
  };
}

/** Plain http(s) links only: terminal output is written by agents and other people. */
export function isWebLink(uri: string): boolean {
  try {
    const url = new URL(uri);
    return (url.protocol === 'https:' || url.protocol === 'http:') && url.hostname.length > 0 && url.hostname.length <= 253;
  } catch {
    return false;
  }
}

export function applyTerminalTheme(term: Terminal, theme: TerminalTheme): void {
  const colors = TERMINAL_THEMES[theme];
  term.options.theme = colors;
  const element = term.element;
  if (!element) return;
  element.style.backgroundColor = colors.background ?? '';
  for (const node of element.querySelectorAll<HTMLElement>('.xterm-viewport')) node.style.backgroundColor = colors.background ?? '';
}

export interface ViewerTerminal {
  readonly term: Terminal;
  applySnapshot(data: Uint8Array, cols: number, rows: number): void;
  write(data: Uint8Array): void;
  resize(cols: number, rows: number): void;
  dispose(): void;
}

export interface ViewerOptions {
  readonly theme: TerminalTheme;
  readonly onLink: (uri: string) => void;
  readonly readOnly: boolean;
}

export function createViewerTerminal(container: HTMLElement, options: ViewerOptions): ViewerTerminal {
  const term = new Terminal({ ...TERMINAL_DEFAULTS, theme: TERMINAL_THEMES[options.theme], disableStdin: options.readOnly });
  const unicode = new Unicode11Addon();
  term.loadAddon(unicode);
  term.unicode.activeVersion = '11';
  term.loadAddon(
    new WebLinksAddon((_event, uri) => {
      if (isWebLink(uri)) options.onLink(uri);
    }),
  );
  const releaseQueries = swallowTerminalQueries(term);
  term.open(container);
  // The element hugs its cells (the pane sizes the PTY, not the element): room on the right for the scrollbar, which
  // xterm.js draws over the element's right edge, so it does not cover the last columns.
  const screen = term.element?.querySelector<HTMLElement>('.xterm-screen');
  if (screen) screen.style.marginRight = `${SCROLLBAR_GUTTER}px`;
  applyTerminalTheme(term, options.theme);
  return {
    term,
    applySnapshot(data, cols, rows) {
      term.write('', () => {
        term.reset();
        term.resize(cols, rows);
      });
      term.write(data);
    },
    write(data) {
      term.write(data);
    },
    resize(cols, rows) {
      term.write('', () => term.resize(cols, rows));
    },
    dispose() {
      releaseQueries();
      term.dispose();
    },
  };
}
