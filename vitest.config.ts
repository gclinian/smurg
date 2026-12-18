import { defineConfig } from 'vitest/config';

// Root runner: `pnpm test` runs the interface's tests (apps/web/vitest.config.ts) exactly as
// `pnpm --filter @smurg/web test` runs them.
export default defineConfig({
  test: {
    projects: ['apps/web'],
  },
});
