// The totals of each day, kept with no end date: Cloudflare keeps the records they are made from for about three
// months. One JSON document in KV, written by the hourly run only.

import { DAY, dayStart, Queries } from './queries.ts';
import type { Kv } from './runtime.ts';
import { COUNTS, FIRST_DAY, type Bucket, type Count, type GitHub } from './shape.ts';

export const HISTORY_KEY = 'history';

export type HistoryDay = Record<Count, number> & {
  /** Web Analytics' page views, and the account's Worker requests. */
  views: number;
  requests: number;
  /** As last seen on that day; only on days when the hourly run ran. */
  accounts?: number;
  downloads?: number;
};

export interface History {
  days: Record<string, HistoryDay>;
}

/** Days are written again this often, for records that arrive late. */
const AGAIN = 2;
const BACK = 30;

export async function readHistory(kv: Kv): Promise<History> {
  const found = (await kv.get(HISTORY_KEY, 'json')) as History | null;
  return { days: found?.days ?? {} };
}

const dayOf = (at: number): string => new Date(at).toISOString().slice(0, 10);

/** Adds the full days that are missing and the last ones again. A query that fails throws, and nothing is written. */
export async function keepHistory(kv: Kv, queries: Queries, now: number, github: GitHub | null): Promise<void> {
  const history = await readHistory(kv);
  const today = dayStart(now);
  const since = Math.max(today - BACK * DAY, Date.parse(`${FIRST_DAY}T00:00:00Z`));
  const window = { unit: 'day' as const, since };
  const [series, views, requests, accounts] = await Promise.all([
    queries.series(window, today - 1),
    queries.views(window),
    queries.requests(since, now),
    queries.accounts(now),
  ]);
  const at = (points: { t: string; n: number }[], t: string): number => points.find((p) => p.t === t)?.n ?? 0;
  const before = JSON.stringify(history);
  for (const { t, ...counts } of series) {
    const day = t.slice(0, 10);
    const old = history.days[day];
    if (old && Date.parse(t) < today - AGAIN * DAY) continue;
    history.days[day] = { ...old, ...counts, views: at(views, t), requests: at(requests, t) };
  }
  // Totals that only go up are read now, so they belong to the day that just ended for its first hours only.
  const ended = history.days[dayOf(today - DAY)];
  if (ended && ended.accounts === undefined) {
    ended.accounts = accounts;
    if (github) ended.downloads = github.total;
  }
  const after = JSON.stringify(history);
  if (after !== before) await kv.put(HISTORY_KEY, after);
}

/** The days of the history before `until`, in the form of the live series. */
export function olderDays(history: History, until: number): Bucket[] {
  return Object.entries(history.days)
    .filter(([day]) => Date.parse(day) < until)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([day, d]) => ({
      t: `${day}T00:00:00.000Z`,
      ...(Object.fromEntries(COUNTS.map((c) => [c, d[c] ?? 0])) as Record<Count, number>),
    }));
}

/** The highest number of accounts that any day of the history knows. */
export const accountsKnown = (history: History): number => Math.max(0, ...Object.values(history.days).map((d) => d.accounts ?? 0));
