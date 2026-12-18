// Which Monaco language (syntax highlighting only: no language-service workers) a file gets, by its name. Only the
// languages listed here are registered in the Monaco chunk (editor/monaco-setup.ts imports exactly MONACO_LANGUAGES):
// each one's tokenizer is its own small lazy chunk, loaded the first time a file of that language opens. Anything
// else is plain text. This module imports nothing heavy: the main chunk may use it.

/** The Monaco language ids smurg registers (each must exist under monaco-editor/languages/definitions/<id>). */
export const MONACO_LANGUAGES = [
  'typescript',
  'javascript',
  'css',
  'scss',
  'less',
  'html',
  'xml',
  'markdown',
  'yaml',
  'ini',
  'python',
  'rust',
  'go',
  'shell',
  'dockerfile',
  'sql',
  'java',
  'kotlin',
  'swift',
  'cpp',
  'csharp',
  'ruby',
  'php',
] as const;

export type MonacoLanguage = (typeof MONACO_LANGUAGES)[number] | 'plaintext';

const BY_NAME: Readonly<Record<string, MonacoLanguage>> = {
  dockerfile: 'dockerfile',
  containerfile: 'dockerfile',
  makefile: 'shell',
  '.bashrc': 'shell',
  '.zshrc': 'shell',
  '.profile': 'shell',
  '.env': 'ini',
  '.gitignore': 'ini',
  '.gitattributes': 'ini',
  '.editorconfig': 'ini',
  '.npmrc': 'ini',
  'cargo.lock': 'ini',
};

const BY_EXTENSION: Readonly<Record<string, MonacoLanguage>> = {
  ts: 'typescript',
  tsx: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  js: 'javascript',
  jsx: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  // JSON is highlighted with the JavaScript tokenizer: Monaco's own JSON mode needs its language worker.
  json: 'javascript',
  jsonc: 'javascript',
  json5: 'javascript',
  css: 'css',
  scss: 'scss',
  less: 'less',
  html: 'html',
  htm: 'html',
  vue: 'html',
  svelte: 'html',
  xml: 'xml',
  svg: 'xml',
  plist: 'xml',
  md: 'markdown',
  markdown: 'markdown',
  mdx: 'markdown',
  yaml: 'yaml',
  yml: 'yaml',
  toml: 'ini',
  ini: 'ini',
  cfg: 'ini',
  conf: 'ini',
  env: 'ini',
  properties: 'ini',
  py: 'python',
  pyi: 'python',
  rs: 'rust',
  go: 'go',
  sh: 'shell',
  bash: 'shell',
  zsh: 'shell',
  sql: 'sql',
  java: 'java',
  kt: 'kotlin',
  kts: 'kotlin',
  swift: 'swift',
  c: 'cpp',
  h: 'cpp',
  cc: 'cpp',
  cpp: 'cpp',
  cxx: 'cpp',
  hpp: 'cpp',
  cs: 'csharp',
  rb: 'ruby',
  php: 'php',
};

/** The language for a `/`-separated path: by the whole file name first, then by its extension; plain text otherwise. */
export function languageFor(path: string): MonacoLanguage {
  const name = (path.split('/').pop() ?? path).toLowerCase();
  const byName = BY_NAME[name];
  if (byName) return byName;
  if (name.startsWith('dockerfile.') || name.endsWith('.dockerfile')) return 'dockerfile';
  if (name.startsWith('.env.')) return 'ini';
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return 'plaintext';
  return BY_EXTENSION[name.slice(dot + 1)] ?? 'plaintext';
}
