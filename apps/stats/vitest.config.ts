import { defineProject } from 'vitest/config';

export default defineProject({
  test: { name: '@smurg/stats', include: ['src/**/*.test.ts', 'page/**/*.test.ts'] },
});
