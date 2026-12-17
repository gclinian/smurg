import { fileURLToPath } from 'node:url';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// `pnpm dev` (against a daemon's --ui-bridge, or inside `tauri dev`), `pnpm dev:mock` (mode `mock`: the in-memory
// fake daemon, no daemon needed), `pnpm build` (dist/, embedded by the Tauri shell: src-tauri/tauri.conf.json).
// `--mode web`: the hosted page (src/web/): its own core in WebAssembly (scripts/build-web-core.mjs first), its own
// dist-web/, served from the root of its origin. VITE_SMURG_RELAY names another relay than https://relay.smurg.ai.
export default defineConfig(({ mode }) => ({
  plugins: [react()],
  // Relative asset URLs: the Tauri shell serves dist/ from its own origin. The hosted page answers /join/… too.
  base: mode === 'web' ? '/' : './',
  clearScreen: false,
  resolve: {
    alias: [
      { find: 'smurg-web-core', replacement: fileURLToPath(new URL(mode === 'web' ? './src/web/core/smurg_web.js' : './src/web/core-stub.ts', import.meta.url)) },
      // y-monaco 0.1.6 deep-imports 'monaco-editor/esm/vs/editor/editor.api.js'; monaco >= 0.56's exports map would
      // turn that into esm/vs/esm/vs/…: map it onto the module editor/monaco-setup.ts loads (one Monaco instance).
      { find: /^monaco-editor\/esm\/vs\/(.*)$/, replacement: 'monaco-editor/$1' },
    ],
    // One Yjs in the bundle: two copies break `instanceof` checks and corrupt documents.
    dedupe: ['yjs', 'y-protocols', 'lib0'],
  },
  // The Monaco editor worker (`?worker` in editor/monaco-setup.ts) is emitted as its own classic-script file of the
  // app's origin, which the Tauri CSP allows with worker-src 'self' (no blob:, no inline worker).
  server: {
    host: 'localhost',
    // tauri.conf.json `devUrl` points here.
    port: mode === 'web' ? 5180 : 5174,
    strictPort: true,
  },
  build: {
    outDir: mode === 'web' ? 'dist-web' : 'dist',
    emptyOutDir: true,
    target: 'es2022',
    // Monaco's lazily loaded chunk is ~3 MB by design; the entry chunk stays small (no Monaco, no Yjs).
    chunkSizeWarningLimit: 4000,
  },
}));
