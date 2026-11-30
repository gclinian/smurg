import { join, resolve } from 'node:path';

/** The repository root. */
export const REPO = resolve(import.meta.dirname, '..', '..', '..', '..');
/** The built interface (`pnpm --filter @smurg/desktop-ui build`). */
export const UI_DIST = join(REPO, 'apps', 'desktop', 'ui', 'dist');
const BIN = join(REPO, 'target', 'debug');
export const SMURG = join(BIN, 'smurg');
export const RELAY = join(BIN, 'smurg-relay-dev');
export const TEST_CLAUDE = join(BIN, 'smurg-test-claude');
