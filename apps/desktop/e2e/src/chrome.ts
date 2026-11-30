// The system Chrome the tests drive (playwright-core downloads no browser), and launch options that keep it inside
// the test: no network beyond loopback, its temp files in the stack's own temp folder.
import { existsSync } from 'node:fs';
import { isAbsolute } from 'node:path';

const CHROME_PATHS = [
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
  '/opt/google/chrome/chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
];

/** `SMURG_TEST_CHROME=<absolute path>` names another Chrome; nothing is ever downloaded. */
export function systemChrome(): string | null {
  const named = process.env['SMURG_TEST_CHROME'];
  if (named !== undefined && named !== '') return isAbsolute(named) && existsSync(named) ? named : null;
  return CHROME_PATHS.find((path) => existsSync(path)) ?? null;
}

/** The loopback names the pages use; every other name fails to resolve inside Chrome. */
const LOOPBACK_HOSTS = ['localhost', '*.localhost', '127.0.0.1', '[::1]'];

export interface ChromeLaunchOptions {
  executablePath: string;
  headless: true;
  args: string[];
  env: Record<string, string>;
}

/**
 * - no network beyond loopback: a fresh Chrome profile fetches components from Google's servers even with
 *   playwright's `--disable-component-update`; every name except the loopback ones fails to resolve;
 * - temp files in `tmp` (TMPDIR; MAC_CHROMIUM_TMPDIR on macOS, where Chrome ignores TMPDIR), removed with the stack.
 * The profile is playwright's own (a fresh one per launch under TMPDIR, removed by close()).
 */
export function chromeLaunchOptions(executablePath: string, tmp: string): ChromeLaunchOptions {
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value;
  env['TMPDIR'] = tmp;
  env['MAC_CHROMIUM_TMPDIR'] = tmp;
  const rules = ['MAP * ~NOTFOUND', ...LOOPBACK_HOSTS.map((host) => `EXCLUDE ${host}`)].join(', ');
  return { executablePath, headless: true, args: [`--host-resolver-rules=${rules}`, '--no-first-run', '--no-default-browser-check'], env };
}
