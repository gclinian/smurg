import { defineConfig } from 'vitest/config';

// Root runner: `pnpm test` runs the desktop interface's tests (apps/desktop/vitest.config.ts) exactly as
// `pnpm --filter @smurg/desktop-ui test` runs them. apps/site is left out on purpose: its tests belong to the
// 0.7.0 product and depend on packages that were removed (docs/DEVELOPMENT.md, "apps/site").
export default defineConfig({
  test: {
    projects: ['apps/desktop'],
  },
});
