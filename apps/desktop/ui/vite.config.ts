import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// `pnpm dev` (against a daemon's --ui-bridge, or inside `tauri dev`), `pnpm dev:mock` (mode `mock`: the in-memory
// fake daemon, no daemon needed), `pnpm build` (dist/, embedded by the Tauri shell: src-tauri/tauri.conf.json).
export default defineConfig({
  plugins: [react()],
  // Relative asset URLs: the Tauri shell serves dist/ from its own origin.
  base: './',
  clearScreen: false,
  server: {
    host: 'localhost',
    // 5173 is the legacy web app's; tauri.conf.json `devUrl` points here.
    port: 5174,
    strictPort: true,
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: 'es2022',
    chunkSizeWarningLimit: 1200,
  },
});
