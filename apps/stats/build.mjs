// Bundles page/ into dist/page.ts, three strings that the Worker answers with. The page is part of the Worker's code
// and not a static asset, so that no part of it is answered before the check in src/app.ts.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { build } from 'vite';

const here = import.meta.dirname;
const read = (name) => readFileSync(join(here, 'page', name), 'utf8');

const built = await build({
  root: here,
  configFile: false,
  logLevel: 'warn',
  build: { write: false, target: 'es2023', lib: { entry: join(here, 'page/main.ts'), formats: ['es'], fileName: 'app' } },
});
const chunks = (Array.isArray(built) ? built : [built]).flatMap((b) => b.output);
if (chunks.length !== 1) throw new Error(`one file expected, got ${chunks.map((c) => c.fileName).join(', ')}`);

const say = (name, text) => `export const ${name}: string = ${JSON.stringify(text)};\n`;
mkdirSync(join(here, 'dist'), { recursive: true });
writeFileSync(
  join(here, 'dist/page.ts'),
  `// Made by build.mjs.\n${say('html', read('index.html'))}${say('css', read('style.css'))}${say('js', chunks[0].code)}`,
);
