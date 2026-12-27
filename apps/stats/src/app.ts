// The Worker behind https://stats.smurg.ai: the page, its two JSON answers, and the hourly run.

import { lastGitHub, refreshGitHub } from './github.ts';
import { accountsKnown, keepHistory, olderDays, readHistory } from './history.ts';
import { DAY, dayStart, Queries, windowOf } from './queries.ts';
import type { Ctx, Env } from './runtime.ts';
import { RANGES, type Live, type Range, type Rest } from './shape.ts';

export interface Page {
  html: string;
  css: string;
  js: string;
}

const HEADERS = {
  'cache-control': 'no-store',
  'content-security-policy':
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src data:; connect-src 'self' https://api.github.com; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  'cross-origin-resource-policy': 'same-origin',
  'referrer-policy': 'no-referrer',
  'strict-transport-security': 'max-age=31536000',
  'x-content-type-options': 'nosniff',
  'x-robots-tag': 'noindex, nofollow',
};

const answer = (body: string, type: string, status = 200): Response =>
  new Response(body, { status, headers: { ...HEADERS, 'content-type': `${type}; charset=utf-8` } });

/** Runs the parts side by side. One that fails becomes `null`, and `failed` says which and why: the rest still shows. */
function parts(): { failed: string[]; read: <T>(name: string, run: () => Promise<T>) => Promise<T | null> } {
  const failed: string[] = [];
  return {
    failed,
    read: async (name, run) => {
      try {
        return await run();
      } catch (e) {
        const why = `${name}: ${e instanceof Error ? e.message : String(e)}`.slice(0, 200);
        console.warn(why);
        if (!failed.includes(why)) failed.push(why);
        return null;
      }
    },
  };
}

export async function live(env: Env, range: Range, now: number): Promise<Live> {
  const q = new Queries(env.ANALYTICS);
  const w = windowOf(range, now);
  const { failed, read } = parts();
  const [recent, active, seen, feed, history] = await Promise.all([
    read('series', () => q.series(w, now)),
    read('active', () => q.active(w.since)),
    read('accounts', () => q.accounts(now)),
    read('feed', () => q.feed(now, 10)),
    read('history', () => readHistory(env.HISTORY)),
  ]);
  const series = recent && range === 'all' && history ? [...olderDays(history, w.since), ...recent] : recent;
  const accounts = seen === null ? null : Math.max(seen, history ? accountsKnown(history) : 0);
  return { range, now: new Date(now).toISOString(), unit: w.unit, series, active, accounts, feed, failed };
}

export async function rest(env: Env, range: Range, now: number): Promise<Rest> {
  const q = new Queries(env.ANALYTICS);
  const w = windowOf(range, now);
  const s = w.since;
  const { failed, read } = parts();
  const [active7, active30, machines, workspaces, pages, referrers, sources, countries, installs, downloads, versions, plan, planEvents, planMails, views, recent, github, history] =
    await Promise.all([
      read('active', () => q.active(windowOf('7d', now).since)),
      read('active', () => q.active(windowOf('30d', now).since)),
      read('machines', () => q.machines(s)),
      read('workspaces', () => q.workspaces(s)),
      read('pages', () => q.pages(s)),
      read('referrers', () => q.referrers(s)),
      read('sources', () => q.sources(s)),
      read('countries', () => q.countries(s)),
      read('installs', () => q.installs(s)),
      read('downloads', () => q.downloads(s)),
      read('versions', () => q.versions(s)),
      read('plan', () => q.plan(now)),
      read('plan', () => q.planEvents(s)),
      read('plan', () => q.planMails(s)),
      read('views', () => q.views(w)),
      read('requests', () => q.requests(s, now)),
      read('github', async () => (await lastGitHub(env.HISTORY)) ?? (await refreshGitHub(env.HISTORY, now))),
      read('history', () => readHistory(env.HISTORY)),
    ]);
  // The days before the recent ones, from the history.
  const from = range === 'all' ? 0 : s;
  const kept = Object.entries(history?.days ?? {})
    .map(([day, d]) => ({ t: `${day}T00:00:00.000Z`, requests: d.requests, views: d.views }))
    .filter((d) => Date.parse(d.t) >= from)
    .sort((a, b) => a.t.localeCompare(b.t));
  const requestsSince = dayStart(now) - 30 * DAY;
  return {
    range,
    now: new Date(now).toISOString(),
    active7,
    active30,
    computers: machines?.computers ?? null,
    browsers: machines?.browsers ?? null,
    workspaces,
    pages,
    referrers,
    sources,
    countries,
    installs,
    downloads,
    versions,
    plan,
    planEvents,
    planMails,
    views: views && [...(w.unit === 'day' ? kept.filter((d) => Date.parse(d.t) < s).map((d) => ({ t: d.t, n: d.views })) : []), ...views],
    requests: recent && [...kept.filter((d) => Date.parse(d.t) < requestsSince).map((d) => ({ t: d.t, n: d.requests })), ...recent],
    github,
    failed,
  };
}

export async function handle(request: Request, env: Env, ctx: Ctx, page: Page, now = Date.now()): Promise<Response> {
  // First of all, and for every path: only what Cloudflare Access let through. No Access application, no page.
  if (!ctx.access?.aud) return answer('This page is private.\n', 'text/plain', 403);
  if (request.method !== 'GET') return answer('Only GET.\n', 'text/plain', 405);
  const url = new URL(request.url);
  switch (url.pathname) {
    case '/':
      return answer(page.html, 'text/html');
    case '/app.js':
      return answer(page.js, 'text/javascript');
    case '/app.css':
      return answer(page.css, 'text/css');
    case '/api/live':
    case '/api/rest': {
      const range = RANGES.find((r) => r === url.searchParams.get('range'));
      if (!range) return answer('{"error":"range"}', 'application/json', 400);
      const body = url.pathname === '/api/live' ? await live(env, range, now) : await rest(env, range, now);
      return answer(JSON.stringify(body), 'application/json');
    }
    default:
      return answer('Not found.\n', 'text/plain', 404);
  }
}

export async function hourly(env: Env, now: number, get: typeof fetch = fetch): Promise<void> {
  const github = await refreshGitHub(env.HISTORY, now, get).catch((e: unknown) => {
    console.warn(`github: ${e instanceof Error ? e.message : String(e)}`);
    return null;
  });
  await keepHistory(env.HISTORY, new Queries(env.ANALYTICS), now, github);
}
