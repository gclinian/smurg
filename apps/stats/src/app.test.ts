import { describe, expect, it } from 'vitest';
import { handle, hourly, live, rest, type Page } from './app.ts';
import { countReleases, refreshGitHub } from './github.ts';
import { HISTORY_KEY, type History } from './history.ts';
import { DAY, windowOf } from './queries.ts';
import type { Ctx, Env } from './runtime.ts';

const NOW = Date.parse('2027-01-05T09:20:00Z');
const PAGE: Page = { html: '<p>page</p>', css: 'p{}', js: 'x' };
const ALLOWED: Ctx = { access: { aud: 'a' }, waitUntil: () => undefined };

type Rows = Record<string, unknown>[];
/** Answers a query by the first pattern that it contains; no rows for the others. */
function env(answers: [RegExp, Rows | Error][], kept: Record<string, unknown> = {}) {
  const asked: { query: string; since: string }[] = [];
  const store = new Map(Object.entries(kept).map(([k, v]) => [k, JSON.stringify(v)]));
  const e: Env = {
    ANALYTICS: {
      query: async ({ query, params }) => {
        asked.push({ query, since: String(params?.since) });
        const found = answers.find(([p]) => p.test(query))?.[1] ?? [];
        if (found instanceof Error) throw found;
        return { data: found };
      },
    },
    HISTORY: { get: async (k) => JSON.parse(store.get(k) ?? 'null') as unknown, put: async (k, v) => void store.set(k, v) },
  };
  return { e, asked, store };
}
const get = (path: string, init?: RequestInit): Request => new Request(`https://stats.smurg.ai${path}`, init);

describe('who may read', () => {
  it('answers 403 to everything that Access did not let through, and asks nothing', async () => {
    const { e, asked } = env([]);
    const forged = { headers: { 'Cf-Access-Jwt-Assertion': 'x.y.z', 'Cf-Access-Authenticated-User-Email': 'ann@example.com', Cookie: 'CF_Authorization=x' } };
    for (const path of ['/', '/app.js', '/app.css', '/api/live?range=7d', '/api/rest?range=7d', '/nothing']) {
      const res = await handle(get(path, forged), e, { waitUntil: () => undefined }, PAGE, NOW);
      expect(res.status, path).toBe(403);
      expect(await res.text()).toBe('This page is private.\n');
    }
    expect((await handle(get('/'), e, { access: { aud: '' }, waitUntil: () => undefined }, PAGE, NOW)).status).toBe(403);
    expect(asked).toEqual([]);
  });

  it('answers the page with a policy that runs only its own script, and keeps it out of caches and indexes', async () => {
    const { e } = env([]);
    const res = await handle(get('/'), e, ALLOWED, PAGE, NOW);
    expect(await res.text()).toBe(PAGE.html);
    expect(res.headers.get('content-security-policy')).toContain("default-src 'none'; script-src 'self'; style-src 'self'");
    expect(res.headers.get('cache-control')).toBe('no-store');
    expect(res.headers.get('x-robots-tag')).toContain('noindex');
  });

  it('knows its paths, its ranges and GET only', async () => {
    const { e } = env([]);
    expect((await handle(get('/x'), e, ALLOWED, PAGE, NOW)).status).toBe(404);
    expect((await handle(get('/api/live?range=1y'), e, ALLOWED, PAGE, NOW)).status).toBe(400);
    expect((await handle(get('/', { method: 'POST' }), e, ALLOWED, PAGE, NOW)).status).toBe(405);
    expect((await handle(get('/api/live?range=24h'), e, ALLOWED, PAGE, NOW)).status).toBe(200);
  });
});

describe('the spans', () => {
  it('are 24 clock hours, or whole UTC days with today as the last', () => {
    expect(new Date(windowOf('24h', NOW).since).toISOString()).toBe('2027-01-04T10:00:00.000Z');
    expect(new Date(windowOf('7d', NOW).since).toISOString()).toBe('2026-12-30T00:00:00.000Z');
    expect(new Date(windowOf('90d', NOW).since).toISOString()).toBe('2026-10-08T00:00:00.000Z');
  });
});

describe('live', () => {
  it('joins the site and the relay by day, fills the empty days, and starts no earlier than the count', async () => {
    const { e } = env([
      [/AS pages,[^]*smurg_site/, [{ t: '2026-12-22 00:00:00', pages: '74', installs: 6 }]],
      [/AS fresh,[^]*smurg_relay/, [{ t: '2026-12-22 00:00:00', active: 4 }, { t: '2027-01-05 00:00:00', active: 2, logins: 1 }]],
    ]);
    const { series, failed } = await live(e, '30d', NOW);
    expect(failed).toEqual([]);
    expect(series).toHaveLength(15);
    expect(series?.[0]).toMatchObject({ t: '2026-12-22T00:00:00.000Z', pages: 74, installs: 6, active: 4 });
    expect(series?.[1]).toMatchObject({ t: '2026-12-23T00:00:00.000Z', pages: 0, active: 0 });
    expect(series?.at(-1)).toMatchObject({ t: '2027-01-05T00:00:00.000Z', active: 2, logins: 1 });
  });

  it('says which part failed and still answers the others', async () => {
    const { e } = env([
      [/APPROX_MAX/, [{ n: 5 }]],
      [/AS fresh/, new Error('Resource limit')],
    ]);
    const answer = await live(e, '7d', NOW);
    expect(answer).toMatchObject({ series: null, accounts: 5, failed: ['series: Resource limit'] });
  });

  it('puts the kept days before the recent ones only for `all`, and knows the accounts of the past', async () => {
    const day = { pages: 9, active: 3, requests: 700, views: 2, accounts: 40 };
    const later = Date.parse('2027-06-01T10:00:00Z');
    const { e } = env([[/APPROX_MAX/, [{ n: 0 }]]], { [HISTORY_KEY]: { days: { '2026-12-22': day, '2027-05-31': day } } });
    const all = await live(e, 'all', later);
    expect(all.series).toHaveLength(91);
    expect(all.series?.[0]).toMatchObject({ t: '2026-12-22T00:00:00.000Z', pages: 9, installs: 0 });
    expect(all.accounts).toBe(40);
    expect((await live(e, '90d', later)).series).toHaveLength(90);
  });

  it('keeps room in the latest events for what is rarer than a page view, and sends no hash', async () => {
    const at = (h: number): string => `2027-01-05 ${String(h).padStart(2, '0')}:00:00`;
    const { e, asked } = env([
      [/blob1 = 'page' ORDER/, Array.from({ length: 10 }, (_, i) => ({ timestamp: at(9 - i / 10 > 8 ? 9 : 8), blob1: 'page', blob2: '/', blob5: 'browser', blob6: 'TW' }))],
      [/blob1 != 'page' AND/, [{ timestamp: at(2), blob1: 'install', blob2: '/install.sh', blob5: 'curl', blob6: 'SG' }]],
      [/blob4 = 'new'\) ORDER/, [{ timestamp: at(1), blob1: 'login', blob3: 'browser', blob4: 'new' }]],
    ]);
    const { feed } = await live(e, '7d', NOW);
    expect(feed).toHaveLength(10);
    expect(feed?.slice(-2)).toEqual([
      { at: '2027-01-05T02:00:00.000Z', kind: 'install', what: '/install.sh', client: 'curl', country: 'SG' },
      { at: '2027-01-05T01:00:00.000Z', kind: 'new', what: '', client: 'browser', country: '' },
    ]);
    for (const { query } of asked.filter((a) => /ORDER BY timestamp/.test(a.query))) expect(query).not.toMatch(/index1|SELECT \*/);
  });
});

describe('rest', () => {
  // Kept, so that no test asks the real GitHub.
  const github = { at: '', total: 712, releases: [] };
  it('counts shared workspaces without sending the pairs', async () => {
    const { e } = env([
      [/AS workspace/, [{ workspace: 'w1', account: 'a1' }, { workspace: 'w1', account: 'a2' }, { workspace: 'w2', account: 'a1' }]],
      [/AS client, COUNT\(DISTINCT blob6\)/, [{ client: 'computer', n: 7 }]],
    ], { github });
    const answer = await rest(e, '7d', NOW);
    expect(answer.workspaces).toEqual({ active: 2, shared: 1 });
    expect(answer).toMatchObject({ computers: 7, browsers: 0 });
    expect(JSON.stringify(answer)).not.toMatch(/"(w1|a1|a2)"/);
  });

  it('has the last sums of the plan, and none before there is a plan', async () => {
    const { e, asked } = env([[/plan_totals' ORDER/, [{ timestamp: '2027-01-05 09:00:00', double2: 3, double3: '2', double4: 4500 }]], [/AS mail/, [{ mail: 'trial_over', client: 'failed', n: 1 }]]], { github });
    expect(await rest(e, '7d', NOW)).toMatchObject({ plan: { trial: 3, paying: 2, cents: 4500 }, planMails: [{ what: 'trial_over failed', n: 1 }] });
    expect((await rest(env([], { github }).e, '7d', NOW)).plan).toBeNull();
    // Plans have another hash of the account: they are not among the active ones.
    await live(e, '7d', NOW);
    expect(asked.find((a) => /AS fresh/.test(a.query))?.query).toMatch(/NOT blob1 IN \('plan', 'mail', 'plan_totals'\)/);
    expect(asked.find((a) => /blob4 = 'new'\) ORDER/.test(a.query))?.query).toMatch(/blob1 != 'plan_totals'/);
  });

  it('asks for at most 31 days of requests, and takes the older ones from the history', async () => {
    const { e, asked } = env([[/workersInvocations/, [{ t: '2027-01-05 00:00:00', n: 70 }]]], {
      github,
      [HISTORY_KEY]: { days: { '2026-11-01': { requests: 900, views: 1 }, '2026-12-30': { requests: 1, views: 1 } } },
    });
    const { requests } = await rest(e, '90d', NOW);
    expect(requests).toEqual([
      { t: '2026-11-01T00:00:00.000Z', n: 900 },
      { t: '2027-01-05T00:00:00.000Z', n: 70 },
    ]);
    const since = asked.find((a) => /workersInvocations/.test(a.query))?.since ?? '';
    expect(NOW - Date.parse(since)).toBeLessThan(32 * DAY);
  });
});

describe('the hourly run', () => {
  const github = { at: '', total: 712, releases: [] };
  const answers: [RegExp, Rows][] = [
    [/AS pages,/, [{ t: '2027-01-04 00:00:00', pages: 12 }, { t: '2027-01-05 00:00:00', pages: 99 }]],
    [/workersInvocations/, [{ t: '2027-01-04 00:00:00', n: 500 }]],
    [/APPROX_MAX/, [{ n: 6 }]],
  ];
  const kept = (store: Map<string, string>): History => JSON.parse(store.get(HISTORY_KEY) ?? 'null') as History;

  it('keeps every full day since the count began, not today, and leaves old days as they are', async () => {
    const { e, store } = env(answers, { github, [HISTORY_KEY]: { days: { '2026-12-25': { pages: 14 } } } });
    await hourly(e, NOW, async () => new Response('limit', { status: 403 }));
    const { days } = kept(store);
    expect(Object.keys(days).sort()).toEqual(Array.from({ length: 14 }, (_, i) => new Date(Date.parse('2026-12-22') + i * DAY).toISOString().slice(0, 10)));
    expect(days['2026-12-25']).toEqual({ pages: 14 });
    expect(days['2027-01-04']).toMatchObject({ pages: 12, requests: 500, accounts: 6, downloads: 712 });
  });

  it('writes nothing when a query fails', async () => {
    const before = { days: { '2027-01-04': { pages: 12 } } };
    const { e, store } = env([[/rumPageload/, []], [/AS pages,/, new Error('down')]], { github, [HISTORY_KEY]: before });
    await expect(hourly(e, NOW, async () => new Response('limit', { status: 403 }))).rejects.toThrow('down');
    expect(kept(store)).toEqual(before);
  });
});

describe("GitHub's counts", () => {
  const body = [
    {
      tag_name: 'v0.11.0',
      published_at: '2026-12-18T01:02:03Z',
      assets: [
        { name: 'smurg-0.11.0-linux-x64.tar.gz', download_count: 3 },
        { name: 'smurg-0.11.0-darwin-arm64.tar.gz', download_count: 2 },
        { name: 'smurg-0.11.0-windows-x64.zip', download_count: 1 },
        { name: 'SHA256SUMS', download_count: 50 },
      ],
    },
  ];
  it('are of the programs, by system', () => {
    expect(countReleases(body, 'now')).toEqual({ at: 'now', total: 6, releases: [{ version: 'v0.11.0', published: '2026-12-18', downloads: 6, linux: 3, macos: 2, windows: 1 }] });
  });
  it('stay as they were when GitHub refuses, and say so when there are none', async () => {
    await expect(refreshGitHub(env([]).e.HISTORY, NOW, async () => new Response('', { status: 403 }))).rejects.toThrow('GitHub answered HTTP 403');
    const { e } = env([], { github: { at: 'before', total: 5, releases: [] } });
    expect(await refreshGitHub(e.HISTORY, NOW, async () => new Response('', { status: 403 }))).toMatchObject({ at: 'before', total: 5 });
    expect(await refreshGitHub(e.HISTORY, NOW, async () => Response.json(body))).toMatchObject({ total: 6 });
  });
});
