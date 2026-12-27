// The queries on Cloudflare's Analytics SQL (docs/STATISTICS.md has the columns), and what the page gets of them.
// The binding adds the account itself. COUNT and countIf weigh by the sampling.

import type { AnalyticsSql } from './runtime.ts';
import { COUNTS, FIRST_DAY, type Bucket, type FeedItem, type FeedKind, type PlanNow, type Point, type Range, type Row } from './shape.ts';

const RELAY = 'events.analyticsEngine.smurg_relay';
const SITE = 'events.analyticsEngine.smurg_site';
export const HOUR = 3_600_000;
export const DAY = 24 * HOUR;
/** Cloudflare refuses a longer span of the Workers' requests in one query (32 days). */
const REQUEST_DAYS = 31;

const ACTIVE = "blob1 IN ('connect', 'login', 'device')";
/** About plans: written under another hash of the account, so these are never counted among the accounts. */
const OF_PLANS = "blob1 IN ('plan', 'mail', 'plan_totals')";
const INSTALLERS = "blob5 IN ('curl', 'wget', 'powershell')";
/** Files of a release that are not the program: mostly bots that follow the page's links. */
const NOT_PROGRAMS = "('SHA256SUMS', 'THIRD-PARTY-NOTICES.txt')";
/** Links between our own pages are not visitors from somewhere. */
const OWN_HOSTS = "('smurg.ai', 'www.smurg.ai', 'web.smurg.ai', 'app.smurg.ai', 'relay.smurg.ai', 'stats.smurg.ai')";

export interface Window {
  unit: 'hour' | 'day';
  /** Start of the first bucket. */
  since: number;
}

export const dayStart = (at: number): number => Math.floor(at / DAY) * DAY;

export function windowOf(range: Range, now: number): Window {
  if (range === '24h') return { unit: 'hour', since: Math.floor(now / HOUR) * HOUR - 23 * HOUR };
  const days = { '7d': 7, '30d': 30, '90d': 90, all: 90 }[range];
  return { unit: 'day', since: dayStart(now) - (days - 1) * DAY };
}

const num = (v: unknown): number => {
  const n = Number(v ?? 0);
  return Number.isFinite(n) ? n : 0;
};
const text = (v: unknown): string => (typeof v === 'string' ? v : '');
/** Cloudflare writes `2026-12-22 00:00:00`, in UTC. */
export const isoOf = (v: unknown): string => new Date(`${text(v).replace(' ', 'T').replace(/Z?$/, 'Z')}`).toISOString();

export class Queries {
  private readonly db: AnalyticsSql;
  constructor(db: AnalyticsSql) {
    this.db = db;
  }

  private async run(since: number, query: string): Promise<Record<string, unknown>[]> {
    return (await this.db.query({ query, params: { since: new Date(since).toISOString() } })).data;
  }

  private async one(since: number, query: string): Promise<number> {
    return num((await this.run(since, query))[0]?.n);
  }

  private async top(since: number, from: string, column: string, where: string, limit = 10): Promise<Row[]> {
    const rows = await this.run(
      since,
      `SELECT ${column} AS what, COUNT(*) AS n FROM ${from} WHERE timestamp >= $since AND ${where} GROUP BY what ORDER BY n DESC LIMIT ${limit}`,
    );
    return rows.map((r) => ({ what: text(r.what), n: num(r.n) }));
  }

  private static bucket(unit: Window['unit']): string {
    return `toStartOfInterval(timestamp, INTERVAL '${unit === 'hour' ? 3600 : 86400}' SECOND) AS t`;
  }

  /** Every hour or day from the window's start until now, the empty ones too. */
  async series(w: Window, now: number): Promise<Bucket[]> {
    const t = Queries.bucket(w.unit);
    const [site, relay, plans] = await Promise.all([
      this.run(
        w.since,
        `SELECT ${t}, countIf(blob1 = 'page' AND blob5 = 'browser') AS pages, countIf(blob1 = 'page' AND blob5 != 'browser') AS pagesOther,
          countIf(blob1 = 'install' AND ${INSTALLERS}) AS installs, countIf(blob1 = 'install' AND NOT ${INSTALLERS}) AS installsOther,
          countIf(blob1 = 'download' AND blob5 != 'bot' AND blob2 NOT IN ${NOT_PROGRAMS}) AS programs,
          countIf(blob1 = 'download' AND (blob5 = 'bot' OR blob2 IN ${NOT_PROGRAMS})) AS files
         FROM ${SITE} WHERE timestamp >= $since GROUP BY t ORDER BY t LIMIT 1000`,
      ),
      this.run(
        w.since,
        `SELECT ${t}, COUNT(DISTINCT index1) AS active, countIf(blob4 = 'new') AS fresh, countIf(blob1 = 'login') AS logins,
          countIf(blob1 = 'device') AS devices, countIf(blob1 = 'connect') AS connects, countIf(blob1 = 'workspace') AS workspaces,
          countIf(blob1 = 'code') AS codes, countIf(blob1 = 'join') AS joins
         FROM ${RELAY} WHERE timestamp >= $since AND NOT ${OF_PLANS} GROUP BY t ORDER BY t LIMIT 1000`,
      ),
      this.run(
        w.since,
        `SELECT ${t}, countIf(blob2 = 'trial') AS trials, countIf(blob2 = 'paid') AS paid, countIf(blob2 = 'ended') AS ended,
          countIf(blob2 = 'charge_failed') AS chargesFailed
         FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'plan' GROUP BY t ORDER BY t LIMIT 1000`,
      ),
    ]);
    const found = new Map<string, Record<string, unknown>>();
    for (const row of [...site, ...relay, ...plans]) {
      const at = isoOf(row.t);
      found.set(at, { ...found.get(at), ...row });
    }
    const step = w.unit === 'hour' ? HOUR : DAY;
    const out: Bucket[] = [];
    for (let at = Math.max(w.since, Date.parse(`${FIRST_DAY}T00:00:00Z`)); at <= now; at += step) {
      const iso = new Date(at).toISOString();
      const row = found.get(iso);
      out.push({ t: iso, ...(Object.fromEntries(COUNTS.map((c) => [c, num(row?.[c])])) as Record<(typeof COUNTS)[number], number>) });
    }
    return out;
  }

  active(since: number): Promise<number> {
    return this.one(since, `SELECT COUNT(DISTINCT index1) AS n FROM ${RELAY} WHERE timestamp >= $since AND ${ACTIVE}`);
  }

  /** The highest number of accounts the relay wrote in 90 days; 0 when it wrote none. */
  accounts(now: number): Promise<number> {
    return this.one(windowOf('90d', now).since, `SELECT APPROX_MAX(double1) AS n FROM ${RELAY} WHERE timestamp >= $since`);
  }

  /**
   * The newest events. Page views are many, so at most half of the list is kept for them when there is enough else:
   * an install or a new account of yesterday is worth more than the tenth view of the last hour.
   */
  async feed(now: number, limit: number): Promise<FeedItem[]> {
    const since = windowOf('30d', now).since;
    const rare = Math.floor(limit / 2);
    const site = (where: string, n: number): Promise<Record<string, unknown>[]> =>
      this.run(since, `SELECT timestamp, blob1, blob2, blob5, blob6 FROM ${SITE} WHERE timestamp >= $since AND ${where} ORDER BY timestamp DESC LIMIT ${n}`);
    const [pages, files, relay] = await Promise.all([
      site("blob1 = 'page'", limit),
      site(`blob1 != 'page' AND blob2 NOT IN ${NOT_PROGRAMS}`, rare),
      this.run(
        since,
        `SELECT timestamp, blob1, blob2, blob3, blob4 FROM ${RELAY} WHERE timestamp >= $since AND blob1 != 'plan_totals' AND (blob1 != 'connect' OR blob4 = 'new') ORDER BY timestamp DESC LIMIT ${rare}`,
      ),
    ]);
    const newest = (a: FeedItem, b: FeedItem): number => b.at.localeCompare(a.at);
    const ofSite = (r: Record<string, unknown>): FeedItem => ({
      at: isoOf(r.timestamp),
      kind: text(r.blob1) as FeedKind,
      what: text(r.blob2),
      client: text(r.blob5),
      country: text(r.blob6),
    });
    const others = [
      ...files.map(ofSite),
      ...relay.map((r): FeedItem => ({
        at: isoOf(r.timestamp),
        kind: (r.blob4 === 'new' ? 'new' : text(r.blob1)) as FeedKind,
        what: r.blob1 === 'plan' || r.blob1 === 'mail' ? text(r.blob2) : '',
        client: text(r.blob3),
        country: '',
      })),
    ]
      .sort(newest)
      .slice(0, rare);
    return [...others, ...pages.map(ofSite).slice(0, limit - others.length)].sort(newest);
  }

  /** Distinct computers and browsers that connected. */
  async machines(since: number): Promise<{ computers: number; browsers: number }> {
    const rows = await this.run(
      since,
      `SELECT blob3 AS client, COUNT(DISTINCT blob6) AS n FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'connect' GROUP BY client LIMIT 10`,
    );
    const of = (client: string): number => num(rows.find((r) => r.client === client)?.n);
    return { computers: of('computer'), browsers: of('browser') };
  }

  /** Workspaces connected to, and those of them that two or more accounts connected to. The pairs stay here. */
  async workspaces(since: number): Promise<{ active: number; shared: number }> {
    const limit = 10_000;
    const pairs = await this.run(
      since,
      `SELECT blob5 AS workspace, index1 AS account, COUNT(*) AS n FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'connect' AND blob5 != '' GROUP BY workspace, account ORDER BY n DESC LIMIT ${limit}`,
    );
    if (pairs.length >= limit) throw new Error('too many pairs of workspace and account for one query');
    const accounts = new Map<string, number>();
    for (const p of pairs) accounts.set(text(p.workspace), (accounts.get(text(p.workspace)) ?? 0) + 1);
    return { active: accounts.size, shared: [...accounts.values()].filter((n) => n >= 2).length };
  }

  pages(since: number): Promise<Row[]> {
    return this.top(since, SITE, 'blob2', "blob1 = 'page' AND blob5 = 'browser'");
  }

  referrers(since: number): Promise<Row[]> {
    return this.top(since, SITE, 'blob3', `blob1 = 'page' AND blob5 = 'browser' AND blob3 != '' AND blob3 NOT IN ${OWN_HOSTS}`);
  }

  sources(since: number): Promise<Row[]> {
    return this.top(since, SITE, 'blob4', "blob4 != ''");
  }

  countries(since: number): Promise<Row[]> {
    return this.top(since, SITE, 'blob6', `(blob5 = 'browser' OR ${INSTALLERS})`, 8);
  }

  async installs(since: number): Promise<Row[]> {
    const rows = await this.run(
      since,
      `SELECT blob2 AS file, blob5 AS client, COUNT(*) AS n FROM ${SITE} WHERE timestamp >= $since AND blob1 = 'install' GROUP BY file, client ORDER BY n DESC LIMIT 12`,
    );
    return rows.map((r) => ({ what: `${text(r.file).replace(/^\//, '')} · ${text(r.client)}`, n: num(r.n) }));
  }

  downloads(since: number): Promise<Row[]> {
    return this.top(since, SITE, 'blob2', "blob1 = 'download' AND blob5 != 'bot'", 12);
  }

  async versions(since: number): Promise<Row[]> {
    const rows = await this.run(
      since,
      `SELECT blob7 AS what, COUNT(DISTINCT blob6) AS n FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'connect' AND blob7 != '' GROUP BY what ORDER BY n DESC LIMIT 10`,
    );
    return rows.map((r) => ({ what: text(r.what), n: num(r.n) }));
  }

  async plan(now: number): Promise<PlanNow | null> {
    const rows = await this.run(
      windowOf('30d', now).since,
      `SELECT timestamp, double2, double3, double4 FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'plan_totals' ORDER BY timestamp DESC LIMIT 1`,
    );
    const r = rows[0];
    return r ? { trial: num(r.double2), paying: num(r.double3), cents: num(r.double4) } : null;
  }

  planEvents(since: number): Promise<Row[]> {
    return this.top(since, RELAY, 'blob2', "blob1 = 'plan'", 12);
  }

  async planMails(since: number): Promise<Row[]> {
    const rows = await this.run(
      since,
      `SELECT blob2 AS mail, blob3 AS client, COUNT(*) AS n FROM ${RELAY} WHERE timestamp >= $since AND blob1 = 'mail' GROUP BY mail, client ORDER BY n DESC LIMIT 20`,
    );
    return rows.map((r) => ({ what: `${text(r.mail)}${r.client === 'failed' ? ' failed' : ''}`, n: num(r.n) }));
  }

  private async points(from: string, w: Window): Promise<Point[]> {
    const rows = await this.run(w.since, `SELECT ${Queries.bucket(w.unit)}, COUNT(*) AS n FROM ${from} WHERE timestamp >= $since GROUP BY t ORDER BY t LIMIT 1000`);
    return rows.map((r) => ({ t: isoOf(r.t), n: num(r.n) }));
  }

  views(w: Window): Promise<Point[]> {
    return this.points('events.rumPageloadEvents', w);
  }

  /** Per UTC day, because the limit is. At most the last 31 days: older ones are in the history. */
  requests(since: number, now: number): Promise<Point[]> {
    return this.points('events.workersInvocations', { unit: 'day', since: Math.max(dayStart(since), dayStart(now) - (REQUEST_DAYS - 1) * DAY) });
  }
}
