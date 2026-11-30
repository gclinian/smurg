import { defineConfig } from 'vitest/config';

// Root runner: `pnpm test` runs the desktop interface's tests (apps/desktop/vitest.config.ts) exactly as
// `pnpm --filter @smurg/desktop-ui test` runs them.
export default defineConfig({
  test: {
    projects: ['apps/desktop'],
  },
});
