#!/usr/bin/env node
// The maintainer's numbers of smurg in one place: visits to smurg.ai, installs, sign-ups and use of the shared
// relay. docs/STATISTICS.md says where each number comes from and what it means.
//
//   node scripts/stats.mjs            the last 14 days
//   node scripts/stats.mjs --days 30  another span (at most 90: Cloudflare keeps the counts about three months)
//   node scripts/stats.mjs --json     everything as JSON
//
// It reads only. It needs a Cloudflare API token that may read analytics (Account Analytics: Read, and
// Zone: Read for smurg.ai), in CLOUDFLARE_API_TOKEN or in the file ~/.config/smurg/cloudflare-token. The token,
// the account id and the zone id are never printed. GitHub's numbers need no login.

import { readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const ZONE = 'smurg.ai';
const REPO = 'gclinian/smurg';
const SITE_DATASET = 'smurg_site';
const RELAY_DATASET = 'smurg_relay';
const FREE_REQUESTS_A_DAY = 100_000;
const API = 'https://api.cloudflare.com/client/v4';

const args = process.argv.slice(2);
const asJson = args.includes('--json');
const daysAt = args.indexOf('--days');
const days = daysAt >= 0 ? Number(args[daysAt + 1]) : 14;
if (!Number.isInteger(days) || days < 1 || days > 90 || args.includes('--help') || args.includes('-h')) {
  console.error('usage: node scripts/stats.mjs [--days N (1 to 90, default 14)] [--json]');
  process.exit(args.includes('--help') || args.includes('-h') ? 0 : 2);
}

function token() {
  const fromEnv = (process.env.CLOUDFLARE_API_TOKEN ?? '').trim();
  if (fromEnv) return fromEnv;
  try {
    return readFileSync(join(homedir(), '.config/smurg/cloudflare-token'), 'utf8').replace(/\s+/g, '');
  } catch {
    return '';
  }
}

const TOKEN = token();
const auth = { Authorization: `Bearer ${TOKEN}` };

// Never lets an id or the token into a message.
let secrets = [TOKEN].filter(Boolean);
const clean = (text) => secrets.reduce((t, s) => t.split(s).join('…'), String(text));

async function cf(path, init = {}) {
  const res = await fetch(`${API}${path}`, { ...init, headers: { ...auth, ...(init.headers ?? {}) } });
  const text = await res.text();
  let body;
  try {
    body = JSON.parse(text);
  } catch {
    throw new Error(`Cloudflare answered HTTP ${res.status}: ${clean(text.slice(0, 200))}`);
  }
  if (!res.ok || body.success === false || (Array.isArray(body.errors) && body.errors.length > 0)) {
    const why = (body.errors ?? []).map((e) => e.message).join('; ') || `HTTP ${res.status}`;
    throw new Error(clean(why));
  }
  return body;
}

async function graphql(query) {
  const body = await cf('/graphql', { method: 'POST', body: JSON.stringify({ query }) });
  return body.data.viewer;
}

/** One query of a Workers Analytics Engine dataset; the rows. A dataset nothing was written to yet has no table. */
async function sql(account, query) {
  const res = await fetch(`${API}/accounts/${account}/analytics_engine/sql`, {
    method: 'POST',
    headers: auth,
    body: `${query} FORMAT JSON`,
  });
  const text = await res.text();
  if (!res.ok) {
    if (/unknown table|does not exist|no such table/i.test(text)) return [];
    throw new Error(clean(text.slice(0, 300)));
  }
  return JSON.parse(text).data ?? [];
}

const iso = (d) => d.toISOString().slice(0, 10);
const today = new Date();
const first = new Date(today.getTime() - (days - 1) * 86_400_000);
const allDays = Array.from({ length: days }, (_, i) => iso(new Date(first.getTime() + i * 86_400_000)));
const since = `timestamp >= toDateTime('${iso(first)} 00:00:00')`;
const DAY = "formatDateTime(timestamp, '%Y-%m-%d')";
const N = 'SUM(_sample_interval)';

/** Runs one part; a part that fails says why and the rest still prints. */
async function part(name, run) {
  try {
    return { name, ...(await run()) };
  } catch (e) {
    return { name, error: clean(e.message ?? e) };
  }
}

const byDay = (rows, key = 'day') => Object.fromEntries(rows.map((r) => [r[key], r]));
const num = (v) => Number(v ?? 0);

// ---------------------------------------------------------------------------------------------------------------
// The parts

async function github() {
  const res = await fetch(`https://api.github.com/repos/${REPO}/releases?per_page=100`, {
    headers: { Accept: 'application/vnd.github+json', 'User-Agent': 'smurg-stats' },
  });
  if (!res.ok) throw new Error(`GitHub answered HTTP ${res.status}`);
  const releases = (await res.json()).map((r) => {
    const files = r.assets.filter((a) => !/SHA256SUMS|\.sig$|NOTICES/.test(a.name));
    const os = { linux: 0, macos: 0, windows: 0 };
    for (const a of files) {
      if (/linux/.test(a.name)) os.linux += a.download_count;
      else if (/darwin|apple|macos/.test(a.name)) os.macos += a.download_count;
      else if (/windows|\.exe|\.msi/.test(a.name)) os.windows += a.download_count;
    }
    return {
      version: r.tag_name,
      published: (r.published_at ?? '').slice(0, 10),
      downloads: files.reduce((n, a) => n + a.download_count, 0),
      ...os,
    };
  });
  return { releases, total: releases.reduce((n, r) => n + r.downloads, 0) };
}

async function edge(zone) {
  const v = await graphql(`{ viewer { zones(filter:{zoneTag:"${zone}"}) {
    httpRequests1dGroups(limit:100, orderBy:[date_ASC], filter:{date_geq:"${allDays[0]}", date_leq:"${allDays.at(-1)}"}) {
      dimensions { date } sum { requests pageViews } uniq { uniques } } } } }`);
  return {
    days: v.zones[0].httpRequests1dGroups.map((g) => ({
      day: g.dimensions.date,
      requests: g.sum.requests,
      pageViews: g.sum.pageViews,
      visitors: g.uniq.uniques,
    })),
  };
}

async function webAnalytics(account, siteTag) {
  const filter = `filter:{siteTag:"${siteTag}", date_geq:"${allDays[0]}", date_leq:"${allDays.at(-1)}"}`;
  const v = await graphql(`{ viewer { accounts(filter:{accountTag:"${account}"}) {
    perDay: rumPageloadEventsAdaptiveGroups(limit:100, orderBy:[date_ASC], ${filter}) { count sum { visits } dimensions { date } }
    pages: rumPageloadEventsAdaptiveGroups(limit:10, orderBy:[count_DESC], ${filter}) { count dimensions { requestPath } }
    referrers: rumPageloadEventsAdaptiveGroups(limit:10, orderBy:[count_DESC], ${filter}) { count dimensions { refererHost } }
    countries: rumPageloadEventsAdaptiveGroups(limit:10, orderBy:[count_DESC], ${filter}) { count dimensions { countryName } }
  } } }`);
  const a = v.accounts[0];
  const top = (groups, key) => groups.map((g) => ({ what: g.dimensions[key] || '(none)', n: g.count }));
  return {
    days: a.perDay.map((g) => ({ day: g.dimensions.date, pageViews: g.count, visits: g.sum.visits })),
    pages: top(a.pages, 'requestPath'),
    referrers: top(a.referrers, 'refererHost'),
    countries: top(a.countries, 'countryName'),
  };
}

async function site(account) {
  const q = (select, rest) => sql(account, `SELECT ${select} FROM ${SITE_DATASET} WHERE ${since} ${rest}`);
  // A release's other files (checksums, notices) are mostly fetched by bots that follow the page's links.
  const program = "blob5 != 'bot' AND blob2 NOT IN ('SHA256SUMS', 'THIRD-PARTY-NOTICES.txt')";
  const people = "blob5 IN ('browser', 'curl', 'wget', 'powershell')";
  const [perDay, pages, referrers, sources, countries, installs, downloads] = await Promise.all([
    q(
      `${DAY} AS day, sumIf(_sample_interval, blob1 = 'page' AND blob5 = 'browser') AS pages,
       sumIf(_sample_interval, blob1 = 'page' AND blob5 != 'browser') AS pages_other,
       sumIf(_sample_interval, blob1 = 'install' AND blob5 IN ('curl', 'wget', 'powershell')) AS installs,
       sumIf(_sample_interval, blob1 = 'install' AND blob5 NOT IN ('curl', 'wget', 'powershell')) AS installs_other,
       sumIf(_sample_interval, blob1 = 'download' AND ${program}) AS downloads,
       sumIf(_sample_interval, blob1 = 'download' AND NOT (${program})) AS downloads_other`,
      'GROUP BY day ORDER BY day',
    ),
    q(`blob2 AS what, ${N} AS n`, "AND blob1 = 'page' AND blob5 = 'browser' GROUP BY what ORDER BY n DESC LIMIT 10"),
    q(
      `blob3 AS what, ${N} AS n`,
      "AND blob1 = 'page' AND blob5 = 'browser' AND blob3 != '' AND blob3 != 'smurg.ai' GROUP BY what ORDER BY n DESC LIMIT 15",
    ),
    q(`blob4 AS what, ${N} AS n`, "AND blob4 != '' GROUP BY what ORDER BY n DESC LIMIT 10"),
    q(`blob6 AS what, ${N} AS n`, `AND ${people} GROUP BY what ORDER BY n DESC LIMIT 10`),
    q(`blob2 AS what, blob5 AS client, ${N} AS n`, "AND blob1 = 'install' GROUP BY what, client ORDER BY n DESC"),
    q(`blob2 AS what, ${N} AS n`, "AND blob1 = 'download' GROUP BY what ORDER BY n DESC LIMIT 12"),
  ]);
  return { days: perDay, pages, referrers, sources, countries, installs, downloads };
}

async function relay(account) {
  const q = (select, rest) => sql(account, `SELECT ${select} FROM ${RELAY_DATASET} WHERE ${rest}`);
  const active = "blob1 IN ('connect', 'login', 'device')";
  const week = `timestamp >= toDateTime('${iso(new Date(today.getTime() - 6 * 86_400_000))} 00:00:00')`;
  const month = `timestamp >= toDateTime('${iso(new Date(today.getTime() - 29 * 86_400_000))} 00:00:00')`;
  const ofPlans = "blob1 IN ('plan', 'mail', 'plan_totals')";
  const [total, perDay, spans, pairs, clients, versions, plan, planEvents, mails] = await Promise.all([
    q('max(double1) AS accounts', '1 = 1'),
    q(
      `${DAY} AS day, count(DISTINCT index1) AS active,
       sumIf(_sample_interval, blob4 = 'new') AS new_accounts,
       sumIf(_sample_interval, blob1 = 'login') AS logins,
       sumIf(_sample_interval, blob1 = 'device') AS computers,
       sumIf(_sample_interval, blob1 = 'connect') AS connections,
       sumIf(_sample_interval, blob1 = 'workspace') AS workspaces,
       sumIf(_sample_interval, blob1 = 'code') AS codes,
       sumIf(_sample_interval, blob1 = 'join') AS joins`,
      `${since} AND NOT ${ofPlans} GROUP BY day ORDER BY day`,
    ),
    Promise.all(
      [
        ['week', week],
        ['month', month],
      ].map(async ([name, when]) => [
        name,
        num((await q('count(DISTINCT index1) AS n', `${when} AND ${active}`))[0]?.n),
      ]),
    ),
    // Which accounts connected to which workspace: the pairs are counted here, never printed.
    q('blob5 AS workspace, index1 AS account', `${month} AND blob1 = 'connect' AND blob5 != '' GROUP BY workspace, account LIMIT 10000`),
    q(
      'blob3 AS client, count(DISTINCT blob6) AS machines, count(DISTINCT index1) AS accounts',
      `${week} AND blob1 = 'connect' GROUP BY client`,
    ),
    q(
      'blob7 AS version, count(DISTINCT blob6) AS machines',
      `${week} AND blob1 = 'connect' AND blob7 != '' GROUP BY version ORDER BY machines DESC LIMIT 8`,
    ),
    q('timestamp, double2 AS trial, double3 AS paying, double4 AS cents', "blob1 = 'plan_totals' ORDER BY timestamp DESC LIMIT 1"),
    q(`blob2 AS what, ${N} AS n`, `${since} AND blob1 = 'plan' GROUP BY what ORDER BY n DESC LIMIT 12`),
    q(`blob2 AS mail, blob3 AS client, ${N} AS n`, `${since} AND blob1 = 'mail' GROUP BY mail, client ORDER BY n DESC LIMIT 20`),
  ]);
  const members = new Map();
  for (const p of pairs) members.set(p.workspace, (members.get(p.workspace) ?? 0) + 1);
  const sizes = [...members.values()];
  if (pairs.length >= 10000) {
    throw new Error('more than 10,000 pairs of workspace and account in 30 days: the count of shared workspaces needs another query');
  }
  return {
    accounts: num(total[0]?.accounts),
    days: perDay,
    active: Object.fromEntries(spans),
    workspaces: { active: sizes.length, shared: sizes.filter((n) => n >= 2).length },
    clients,
    versions,
    plan: plan[0]
      ? {
          trial: num(plan[0].trial),
          paying: num(plan[0].paying),
          cents: num(plan[0].cents),
          events: planEvents,
          mails: mails.map((m) => ({ what: m.client === 'failed' ? `${m.mail} (failed)` : m.mail, n: m.n })),
        }
      : null,
  };
}

async function workers(account) {
  const v = await graphql(`{ viewer { accounts(filter:{accountTag:"${account}"}) {
    workersInvocationsAdaptive(limit:1000, filter:{date_geq:"${allDays[0]}", date_leq:"${allDays.at(-1)}"}) {
      sum { requests } dimensions { date scriptName } } } } }`);
  const perDay = {};
  for (const g of v.accounts[0].workersInvocationsAdaptive) {
    const d = (perDay[g.dimensions.date] ??= { day: g.dimensions.date, requests: 0, scripts: {} });
    d.requests += g.sum.requests;
    d.scripts[g.dimensions.scriptName] = g.sum.requests;
  }
  return { days: Object.values(perDay).sort((a, b) => a.day.localeCompare(b.day)) };
}

// ---------------------------------------------------------------------------------------------------------------
// Printing

function table(head, rows) {
  if (rows.length === 0) return '  (nothing yet)\n';
  const cells = [head, ...rows].map((r) => r.map((c) => String(c ?? '')));
  const width = head.map((_, i) => Math.max(...cells.map((r) => r[i].length)));
  const line = (r) => `  ${r.map((c, i) => (i === 0 ? c.padEnd(width[i]) : c.padStart(width[i]))).join('  ')}`;
  return `${[line(cells[0]), `  ${width.map((w) => '-'.repeat(w)).join('  ')}`, ...cells.slice(1).map(line)].join('\n')}\n`;
}

const top = (rows) => table(['', 'count'], rows.map((r) => [r.what || '(none)', num(r.n)]));

function print(r) {
  const out = [];
  const say = (s = '') => out.push(s);
  const failed = (p) => {
    if (p.error) say(`  not available: ${p.error}\n`);
    return Boolean(p.error);
  };
  say(`smurg, ${allDays[0]} to ${allDays.at(-1)} (${days} days, UTC). What each number means: docs/STATISTICS.md\n`);

  say('SIGN-UPS AND USE (relay.smurg.ai, counted by the relay)');
  if (!failed(r.relay)) {
    const x = r.relay;
    say(`  accounts ever seen: ${x.accounts}   active in 7 days: ${x.active.week}   in 30 days: ${x.active.month}`);
    say(`  workspaces connected to in 30 days: ${x.workspaces.active}, with two or more accounts: ${x.workspaces.shared}`);
    const c = Object.fromEntries(x.clients.map((k) => [k.client, k]));
    say(
      `  connected in 7 days: ${num(c.computer?.machines)} computers, ${num(c.browser?.machines)} browsers` +
        (x.versions.length ? `   versions: ${x.versions.map((v) => `${v.version} ×${v.machines}`).join(', ')}` : ''),
    );
    if (x.plan) {
      say(`  plan: ${x.plan.trial} in the trial, ${x.plan.paying} paying, US$${(x.plan.cents / 100).toFixed(2)} a month before tax and fees`);
      const line = (rows) => rows.map((k) => `${k.what} ×${num(k.n)}`).join(', ') || '(nothing yet)';
      say(`    what happened: ${line(x.plan.events)}`);
      say(`    mails: ${line(x.plan.mails)}`);
    }
    say();
    const d = byDay(x.days);
    say(
      table(
        ['day', 'active', 'new', 'logins', 'computers', 'connections', 'workspaces', 'codes', 'joins'],
        allDays.map((day) => [
          day,
          num(d[day]?.active),
          num(d[day]?.new_accounts),
          num(d[day]?.logins),
          num(d[day]?.computers),
          num(d[day]?.connections),
          num(d[day]?.workspaces),
          num(d[day]?.codes),
          num(d[day]?.joins),
        ]),
      ),
    );
  }

  say('VISITS TO smurg.ai');
  const e = r.edge.error ? {} : byDay(r.edge.days);
  const w = r.web.error ? {} : byDay(r.web.days);
  const s = r.site.error ? {} : byDay(r.site.days);
  for (const p of [r.edge, r.web, r.site]) if (p.error) say(`  ${p.name} not available: ${p.error}`);
  say(
    table(
      ['day', 'pages (browsers)', 'pages (bots, other)', 'Web Analytics views', 'visits', 'edge visitors', 'edge requests'],
      allDays.map((day) => [
        day,
        num(s[day]?.pages),
        num(s[day]?.pages_other),
        num(w[day]?.pageViews),
        num(w[day]?.visits),
        num(e[day]?.visitors),
        num(e[day]?.requests),
      ]),
    ),
  );
  if (!r.site.error) {
    say('  Pages (the site\'s own count, browsers)');
    say(top(r.site.pages));
    say('  Where visitors came from (the linking site)');
    say(top(r.site.referrers));
    if (r.site.sources.length) {
      say('  ref / utm_source in the link');
      say(top(r.site.sources));
    }
    say('  Countries (browsers and installers)');
    say(top(r.site.countries));
  }
  if (!r.web.error && r.web.referrers.length) {
    say('  Where visitors came from (Cloudflare Web Analytics)');
    say(top(r.web.referrers));
  }

  say('INSTALLS');
  if (!r.site.error) {
    say(
      table(
        ['day', 'installer fetched (curl, wget, PowerShell)', 'by a browser or bot', 'programs downloaded', 'other files, bots'],
        allDays.map((day) => [day, num(s[day]?.installs), num(s[day]?.installs_other), num(s[day]?.downloads), num(s[day]?.downloads_other)]),
      ),
    );
    say('  Installer by file and program');
    say(table(['file', 'program', 'count'], r.site.installs.map((i) => [i.what, i.client, num(i.n)])));
  }
  if (!failed(r.github)) {
    say(`  Files downloaded from GitHub's releases, ever: ${r.github.total} (installs, updates, CI and tests together)`);
    say(
      table(
        ['release', 'published', 'downloads', 'Linux', 'macOS', 'Windows'],
        r.github.releases.slice(0, 8).map((g) => [g.version, g.published, g.downloads, g.linux, g.macos, g.windows]),
      ),
    );
  }

  say('THE FREE LIMIT (Worker requests a day, the whole account)');
  if (!failed(r.workers)) {
    say(
      table(
        ['day', 'requests', `of ${FREE_REQUESTS_A_DAY.toLocaleString('en')}`, 'relay', 'site'],
        r.workers.days.map((d) => [
          d.day,
          d.requests,
          `${((d.requests / FREE_REQUESTS_A_DAY) * 100).toFixed(1)}%`,
          num(d.scripts['smurg-relay-rs']),
          num(d.scripts['smurg-site']),
        ]),
      ),
    );
    const most = Math.max(0, ...r.workers.days.map((d) => d.requests));
    if (most > FREE_REQUESTS_A_DAY / 2) {
      say('  ! More than half of the limit was used on one day: see crates/smurg-site-worker/wrangler.toml.\n');
    }
  }
  process.stdout.write(`${out.join('\n')}\n`);
}

// ---------------------------------------------------------------------------------------------------------------

async function main() {
  if (!TOKEN) {
    console.error('No Cloudflare token: set CLOUDFLARE_API_TOKEN or write it into ~/.config/smurg/cloudflare-token');
    process.exit(2);
  }
  let account = '';
  let zone = '';
  let siteTag = '';
  const ids = await part('Cloudflare', async () => {
    account = (await cf('/accounts')).result[0]?.id ?? '';
    zone = (await cf(`/zones?name=${ZONE}`)).result[0]?.id ?? '';
    secrets = [TOKEN, account, zone].filter(Boolean);
    if (!account || !zone) throw new Error(`the token sees no account or not the zone ${ZONE}`);
    const sites = (await cf(`/accounts/${account}/rum/site_info/list`)).result ?? [];
    siteTag = sites.find((s) => s.ruleset?.zone_name === ZONE || s.host === ZONE)?.site_tag ?? '';
    if (siteTag) secrets.push(siteTag);
    return {};
  });
  if (ids.error) {
    console.error(`Cloudflare: ${ids.error}`);
    process.exit(1);
  }
  const [g, e, w, s, r, k] = await Promise.all([
    part('GitHub', github),
    part('Cloudflare edge', () => edge(zone)),
    part('Cloudflare Web Analytics', () => {
      if (!siteTag) throw new Error(`no Web Analytics site for ${ZONE}`);
      return webAnalytics(account, siteTag);
    }),
    part('the site\'s own count', () => site(account)),
    part('the relay\'s count', () => relay(account)),
    part('Worker requests', () => workers(account)),
  ]);
  const result = { from: allDays[0], to: allDays.at(-1), github: g, edge: e, web: w, site: s, relay: r, workers: k };
  if (asJson) process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
  else print(result);
}

main().catch((e) => {
  console.error(clean(e.stack ?? e));
  process.exit(1);
});
