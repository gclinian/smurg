// @vitest-environment node
// Languages by file name, cursor colours and their CSS, and the chunk rule: Monaco and Yjs are reached from the
// app's entry only through dynamic imports (the terminal-first start of the app never loads them).
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { languageFor, MONACO_LANGUAGES } from './language.ts';
import { colorFor, cssString, cursorCss, PRESENCE_COLORS, remoteCursors } from './presence.ts';

const SRC = join(import.meta.dirname, '..');

describe('languages', () => {
  it('chooses the highlighting by file name', () => {
    expect(languageFor('src/a.ts')).toBe('typescript');
    expect(languageFor('App.TSX')).toBe('typescript');
    expect(languageFor('package.json')).toBe('javascript');
    expect(languageFor('Cargo.toml')).toBe('ini');
    expect(languageFor('docker/Dockerfile')).toBe('dockerfile');
    expect(languageFor('Dockerfile.dev')).toBe('dockerfile');
    expect(languageFor('README.md')).toBe('markdown');
    expect(languageFor('src/main.rs')).toBe('rust');
    expect(languageFor('.env.local')).toBe('ini');
    expect(languageFor('LICENSE')).toBe('plaintext');
    expect(languageFor('a.unknown')).toBe('plaintext');
  });

  it('registers exactly the languages it chooses from, and no others', () => {
    const setup = readFileSync(join(SRC, 'editor', 'monaco-setup.ts'), 'utf8');
    const registered = [...setup.matchAll(/^import 'monaco-editor\/languages\/definitions\/([a-z-]+)\/register';$/gm)].map((m) => m[1]);
    expect(registered.sort()).toEqual([...MONACO_LANGUAGES].sort());
    expect(setup).not.toContain('languages/register.all');
    expect(setup).not.toContain('languages/definitions/register.all');
  });
});

describe('cursors', () => {
  it('gives each member a stable colour of the palette', () => {
    expect(colorFor('u_mei')).toBe(colorFor('u_mei'));
    expect(PRESENCE_COLORS).toContain(colorFor('u_mei'));
    const colours = new Set(['u_ian', 'u_mei', 'u_ravi', 'u_sofia', 'u_a', 'u_b'].map(colorFor));
    expect(colours.size).toBeGreaterThan(2);
  });

  it('reads others’ states only, and never lets a name break out of the stylesheet', () => {
    const states = new Map<number, Record<string, unknown>>([
      [1, { user: { id: 'u_me', name: 'Me' } }],
      [2, { user: { id: 'u_x', name: '"}body{display:none}' } }],
      [3, { selection: null }],
      [4, { user: { name: '小美' } }],
    ]);
    const cursors = remoteCursors(states, 1);
    expect(cursors.map((c) => c.clientId)).toEqual([2, 4]);
    expect(cursors[1]?.color).toBe(colorFor('小美'));
    const css = cursorCss(cursors);
    expect(css).not.toContain('}body{');
    expect(cssString('a"b')).toBe('"a\\22 b"');
    expect(css).toContain('.yRemoteSelectionHead-2::after');
  });
});

/** Static imports (`import … from '…'`, `import '…'`), not `import('…')`. */
function staticImports(file: string): string[] {
  const text = readFileSync(file, 'utf8');
  return [...text.matchAll(/^\s*(?:import|export)\s+(?:type\s+)?(?:[^'";]*?\s+from\s+)?['"]([^'"]+)['"]/gm)]
    .filter((m) => !/^\s*import\s+type\s/.test(m[0]) && !/^\s*export\s+type\s/.test(m[0]))
    .map((m) => m[1] as string);
}

describe('chunks', () => {
  it('keeps Monaco, y-monaco and Yjs out of what the entry loads statically', () => {
    const seen = new Set<string>();
    const packages = new Set<string>();
    const walk = (file: string): void => {
      if (seen.has(file)) return;
      seen.add(file);
      for (const spec of staticImports(file)) {
        if (spec.startsWith('.')) {
          const target = resolve(dirname(file), spec);
          if (/\.(ts|tsx)$/.test(target) && statSync(target, { throwIfNoEntry: false })) walk(target);
        } else packages.add(spec.split('/').slice(0, spec.startsWith('@') ? 2 : 1).join('/'));
      }
    };
    walk(join(SRC, 'main.tsx'));
    expect(seen.size).toBeGreaterThan(20);
    for (const heavy of ['monaco-editor', 'y-monaco', 'yjs', 'y-protocols', 'lib0']) expect([heavy, packages.has(heavy)]).toEqual([heavy, false]);
    expect([...seen].some((f) => f.endsWith('SharedEditor.tsx') || f.endsWith('monaco-setup.ts') || f.endsWith('mock-transport.ts'))).toBe(false);
    expect(readdirSync(join(SRC, 'editor'))).toContain('monaco-setup.ts');
  });
});

describe('which files the editor opens', () => {
  it('takes the machine’s binary verdict, then the size', async () => {
    const { classifyRead, EDITOR_MAX_BYTES } = await import('./EditorPane.tsx');
    expect(classifyRead({ binary: true }, 10)).toEqual({ kind: 'binary', size: 10 });
    expect(classifyRead({ binary: false }, 10)).toEqual({ kind: 'text' });
    expect(classifyRead({}, 10)).toEqual({ kind: 'text' });
    expect(classifyRead({ binary: false }, EDITOR_MAX_BYTES + 1)).toEqual({ kind: 'large', size: EDITOR_MAX_BYTES + 1 });
  });
});
