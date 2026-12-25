import { defineConfig } from 'vitest/config';

// Root runner: `pnpm test` runs the tests of the interface (apps/web) and of the statistics page (apps/stats)
// exactly as `pnpm --filter <package> test` runs them.
export default defineConfig({
  test: {
    projects: ['apps/web', 'apps/stats'],
  },
});
