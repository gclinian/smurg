// The root runner (vitest.config.ts: projects `apps/*`) finds this directory as a project. Without this file it
// would run the UI's tests with no DOM and no setup; with it they run exactly as `pnpm --filter
// @smurg/desktop-ui test` runs them. JSX needs no plugin here: Vite compiles it as ui/tsconfig.json says (react-jsx). (The Tauri shell's tests are Rust: `cargo test` in src-tauri.)
import { defineProject } from 'vitest/config';

export default defineProject({
  test: {
    name: '@smurg/desktop-ui',
    environment: 'jsdom',
    setupFiles: ['./ui/src/testing/setup.ts'],
    include: ['ui/src/**/*.test.{ts,tsx}'],
    testTimeout: 15_000,
  },
});
