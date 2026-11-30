// Runs once before the scenarios: builds the binaries the stack runs (the daemon and CLI, the stand-in for Claude
// Code, the dev relay) and checks that the interface was built (the package's `test` script builds it first).
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { systemChrome } from './chrome.ts';
import { REPO, UI_DIST } from './paths.ts';

export default function setup(): void {
  if (!systemChrome()) throw new Error('no system Chrome found (/usr/bin/google-chrome); set SMURG_TEST_CHROME to an absolute path');
  if (!existsSync(join(UI_DIST, 'index.html'))) throw new Error(`the interface is not built (${UI_DIST}): run pnpm --filter @smurg/desktop-ui build`);
  const built = spawnSync('cargo', ['build', '-p', 'smurg-cli', '-p', 'smurg-relay-dev'], { cwd: REPO, stdio: 'inherit' });
  if (built.status !== 0) throw new Error(`cargo build failed (exit ${built.status ?? built.signal})`);
}
