import { defineConfig } from 'vitest/config';

// One file, one fork, in order: the scenarios share one stack (a relay, two daemons, two Chrome pages) and build on
// each other. The binaries are built once, before any test (src/global-setup.ts).
export default defineConfig({
  test: {
    include: ['tests/**/*.e2e.test.ts'],
    globalSetup: ['./src/global-setup.ts'],
    pool: 'forks',
    fileParallelism: false,
    sequence: { concurrent: false },
    testTimeout: 120_000,
    hookTimeout: 180_000,
    // A failed scenario leaves the next ones without their starting state: stop at the first failure.
    bail: 1,
  },
});
