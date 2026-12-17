#!/usr/bin/env node
// Builds the core of the web app (crates/smurg-web) to WebAssembly for the interface:
// apps/desktop/ui/src/web/core/{smurg_web.js,smurg_web_bg.wasm} (not committed).
//
//   node scripts/build-web-core.mjs
//
// Needs the Rust target wasm32-unknown-unknown and wasm-bindgen's command in the version Cargo.lock pins. That is
// looked for in $WASM_BINDGEN, the repo's .tools, worker-build's cache and PATH; when it is nowhere, `cargo install`
// puts it in .tools. wasm-opt makes the file smaller when it is there; the result works the same without it.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const OUT = join(ROOT, 'apps', 'desktop', 'ui', 'src', 'web', 'core');
const TARGET = join(ROOT, 'target', 'web');

function run(command, args, env = {}) {
  const r = spawnSync(command, args, { cwd: ROOT, stdio: 'inherit', env: { ...process.env, ...env } });
  if (r.error) throw r.error;
  if (r.status !== 0) process.exit(r.status ?? 1);
}

const lock = readFileSync(join(ROOT, 'Cargo.lock'), 'utf8');
const version = /name = "wasm-bindgen"\nversion = "([^"]+)"/.exec(lock)?.[1];
if (!version) throw new Error('no wasm-bindgen in Cargo.lock');

/** The files under worker-build's cache folders that start with `prefix`. */
function cached(prefix, name) {
  const base = join(homedir(), '.cache', 'worker-build');
  if (!existsSync(base)) return [];
  return readdirSync(base)
    .filter((d) => d.startsWith(prefix))
    .flatMap((d) => [join(base, d, name), join(base, d, 'bin', name), ...readdirSync(join(base, d)).map((x) => join(base, d, x, name))]);
}

function tool(candidates, ok) {
  for (const c of candidates) {
    if (!c || (c.includes('/') && !existsSync(c))) continue;
    const r = spawnSync(c, ['--version'], { encoding: 'utf8' });
    if (r.status === 0 && ok(r.stdout)) return c;
  }
  return null;
}

const installed = join(ROOT, '.tools', 'cargo', 'bin', 'wasm-bindgen');
const rightVersion = (text) => text.trim().split(' ')[1] === version;
const candidates = [process.env['WASM_BINDGEN'], installed, ...cached('wasm-bindgen-', 'wasm-bindgen'), 'wasm-bindgen'];
let bindgen = tool(candidates, rightVersion);
if (!bindgen) {
  run('cargo', ['install', '--locked', '--root', join(ROOT, '.tools', 'cargo'), `wasm-bindgen-cli@${version}`]);
  bindgen = installed;
}

run('cargo', ['build', '--release', '--locked', '-p', 'smurg-web', '--lib', '--target', 'wasm32-unknown-unknown', '--target-dir', TARGET], {
  // For getrandom 0.3, which snow still uses.
  RUSTFLAGS: '--cfg getrandom_backend="wasm_js"',
  CARGO_PROFILE_RELEASE_OPT_LEVEL: 's',
  CARGO_PROFILE_RELEASE_LTO: 'true',
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '1',
  CARGO_PROFILE_RELEASE_PANIC: 'abort',
});
rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });
run(bindgen, ['--target', 'web', '--no-typescript', '--out-dir', OUT, join(TARGET, 'wasm32-unknown-unknown', 'release', 'smurg_web.wasm')]);

const wasm = join(OUT, 'smurg_web_bg.wasm');
const opt = tool([process.env['WASM_OPT'], ...cached('wasm-opt-', 'wasm-opt'), 'wasm-opt'], () => true);
if (opt) {
  // What rustc uses, and no more: with every feature on, wasm-opt writes forms that browsers do not read yet.
  const features = ['bulk-memory', 'sign-ext', 'mutable-globals', 'nontrapping-float-to-int', 'reference-types', 'multivalue'];
  run(opt, ['-Os', ...features.map((f) => `--enable-${f}`), '--strip-debug', '--strip-producers', '-o', `${wasm}.small`, wasm]);
  renameSync(`${wasm}.small`, wasm);
}
console.log(`smurg_web_bg.wasm: ${Math.round(statSync(wasm).size / 1024)} KiB`);
