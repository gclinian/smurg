# Statistics

What the maintainer counts about smurg, where each number comes from, and how to read it. For the people who use
the shared services the same is said in the [privacy policy](https://smurg.ai/privacy/#statistics): when a column
below changes, that page changes with it, in both languages.

```sh
node scripts/stats.mjs              # the last 14 days
node scripts/stats.mjs --days 30    # at most 90
node scripts/stats.mjs --json
```

The command only reads. It needs a Cloudflare API token that may read analytics (`Account Analytics: Read`, and
`Zone: Read` for smurg.ai) in `CLOUDFLARE_API_TOKEN` or in `~/.config/smurg/cloudflare-token`; it never prints the
token, the account id or the zone id. GitHub's numbers need no login.

## The numbers, from a visit to steady use

| Step | Number | Counted by | Kept |
| --- | --- | --- | --- |
| Somebody opens smurg.ai | pages (browsers) | the site's Worker, dataset `smurg_site` | about 3 months |
| | Web Analytics views, visits | Cloudflare Web Analytics (the script on each page) | 6 months |
| | edge visitors, edge requests | Cloudflare's edge, for the whole zone | about 1 month by day |
| They fetch the installer | installer fetched | the site's Worker | about 3 months |
| The installer downloads the program | downloads per release | GitHub | for good, as totals only |
| They sign up | new accounts, accounts ever seen | the relay, dataset `smurg_relay` and its storage | 3 months; the total for good |
| They pay | accounts in the trial, accounts that pay, income a month, what happened to plans, mails about them | the relay, once its plan has started | about 3 months; the page's daily sums for good |
| They use it | active accounts, connections, workspaces, codes, joins | the relay | about 3 months |

How the three counts of visits differ:

- **The site's own count** is exact and sees every request for a page, also of a visitor whose browser blocks
  scripts. It tells browsers from other programs by the `User-Agent` only, so a bot that says it is a browser is
  counted as one. It cannot tell two visits of one person from two people: it keeps nothing that names a visitor.
- **Cloudflare Web Analytics** counts only browsers that run its script, so content blockers lower it (a lot,
  among developers). It has its own dashboard: Cloudflare, *Analytics & Logs*, *Web Analytics*, `smurg.ai`.
- **The edge** counts everything the zone answers, bots and scanners included, and its unique visitors are
  distinct IP addresses. Its numbers by path are estimated from a sample.

`installer fetched` counts `GET /install.sh` and `/install.ps1` by curl, wget or PowerShell, which is how the
install line runs them; a browser that opens the file to read it is in the next column. `smurg update` does not
fetch the installer (it carries its own copy), so this is new installs. `programs
downloaded` are downloads through smurg.ai (`/download/<name>`) of the program itself by anything that does not say
it is a bot; the checksums and notices next to them are fetched far more often, mostly by bots, and are in the last
column. GitHub's downloads are all downloads of a
release's files: installs, updates, CI and tests together.

## What the site's Worker writes (`smurg_site`)

One data point for a `GET` that was served (200 or 304) of a page or an installer, and for a download of the list
that was redirected. Nothing for any other request. `crates/smurg-site-worker/src/lib.rs`, `visit`.

| Column | What |
| --- | --- |
| `index1`, `blob1` | `page`, `install` or `download` |
| `blob2` | the page's or installer's path, or the download's name |
| `blob3` | the host name of the `Referer` (never its path or query), or empty |
| `blob4` | the `ref` or `utm_source` of the address when it is one plain word, or empty |
| `blob5` | `browser`, `curl`, `wget`, `powershell`, `bot`, `other` or `none` (never the `User-Agent` itself) |
| `blob6` | the country (two letters), or empty |

No IP address, no cookie, nothing that names a visitor. To see where people come from, give a link a word:
`https://smurg.ai/?ref=hn`.

## What the relay writes (`smurg_relay`)

One data point per event. `crates/smurg-relay-core/src/stats.rs` and `router.rs`, `count`.

| Column | What |
| --- | --- |
| `index1` | a hash of the account id; for `plan` and `mail` another hash of it (`plan`, not `account`), empty for `plan_totals`. So these three kinds are left out wherever accounts are counted |
| `blob1` | `login` (a person logged in in a browser), `device` (a computer finished its login), `connect` (a computer or the page passed a room socket's checks), `workspace` (a workspace was created), `code` (a code was made), `join` (a typed code named a workspace), `plan` (something happened to an account's plan), `mail` (a mail about a plan), `plan_totals` (the sums over all accounts, each time the relay has gone through them) |
| `blob2` | for `login`: `google` or `dev`; for `connect`: `own` (the room of the account's own computers), `owner` (a workspace the account created) or `member`; for `plan`: `trial`, `checkout` (the payment page was opened), `paid`, `charge_failed`, `charge_made_good`, `cancelled`, `resumed`, `ended`, `more_places`, `fewer_places` or `unsaid` (Polar could not be asked about a subscription whose period is over: look at the access token); for `mail`: which one (`trial_started`, `plan_started` (for what was shared before the relay charged), `trial_over`, …) |
| `blob3` | `computer` (a bearer token) or `browser` (the page's cookie); for `mail`: `failed` when it could not be sent, else empty |
| `blob4` | `new` when the relay saw the account for the first time ever, else empty |
| `blob5` | a hash of the workspace id, or empty |
| `blob6` | a hash of the computer's id (`connect`), or empty |
| `blob7` | the version of smurg that sent the request, or empty (a browser sends none) |
| `double1` | on a `login`, and on an account's first event: how many accounts the relay has seen |
| `double2`, `double3`, `double4` | on `plan_totals`: accounts in the trial, accounts that pay, and US cents a month altogether, before tax and Polar's fees |

A hash is the first 16 bytes of SHA-256 over `smurg-stats:<kind>:<id>`: the same id always gives the same hash, so
distinct accounts, workspaces and computers can be counted, and no name, email address or IP address is in a data
point. The relay cannot count what members send each other: it never sees it.

Besides the data points, a relay that counts stores, with no end date, in its own storage (`KvCell`):

- `account:<hash>`: the day it first saw the account. This is what makes a sign-up countable once.
- `stats:accounts`: how many accounts it has seen.

An account that existed before the counting began is counted the first time it logs in or connects after that.
So `accounts ever seen` grows towards the real number for about a month (a login lasts 30 days), and the first
days show old accounts as `new`.

`active` on a day is the number of distinct accounts with any event that day; over 7 and 30 days, with a login, a
computer's login or a connection. A daemon reconnects many times a day, so `connections` says little by itself.
`workspaces with two or more accounts` are the workspaces that distinct accounts connected to in 30 days.

## The page: stats.smurg.ai

<https://stats.smurg.ai> shows all of it on one page, in English or Chinese, on a phone too: the way from a visit to
use, the totals, page views and active accounts over time, the latest events, GitHub's downloads by release, where
visitors come from, countries, the free limit, and a table of every number per day. While its tab is in view it asks
for new numbers every minute (lists and totals every five); a hidden tab asks nothing.

**Who can open it.** Only members of the Cloudflare account. Cloudflare Access asks for the login (24 hours) before
the Worker runs, through the application `smurg-stats - Cloudflare Workers` in Zero Trust, made by hand on 2026-12-25;
it names the Worker and also the host name `stats.smurg.ai`. The Worker checks once more: without `ctx.access`, which
only Access can set, it answers 403 to everything. To let somebody else in, change the policy of that application.

**What it reads.** `apps/stats/src/queries.ts`, on Cloudflare's Analytics SQL through a binding, so there is no API
token in it. It sends the browser sums only: the pairs of account and workspace that `with two or more people` is
counted from stay in the Worker. Its numbers are those of the command, with these differences:

- "24 hours" is the last 24 clock hours, shown in the reader's time. Every other span is whole UTC days, today included.
- Computers, browsers and workspaces are of the chosen span; the command always takes 7 and 30 days.
- Links between smurg's own sites are left out of "Where visitors come from".
- Of the latest events, half of the list is kept for what is rarer than a page view.
- The plan's tiles show the newest `plan_totals`; before there is one, they are not on the page.
- The edge's visitors and requests are not on it: use the command.

**The history.** Once an hour the Worker writes the totals of each full day into its KV namespace, with no end date
(`src/history.ts`): only numbers, no hash. The span "All" draws them. Distinct accounts cannot be added up over days,
so for "All" the active accounts are those of 90 days.

**GitHub.** GitHub limits questions without a login per address, and Workers share theirs, so it often refuses the
Worker (403). Then the page asks GitHub from the reader's browser. The history has the total of GitHub's downloads
only for days on which GitHub answered the Worker.

## The dashboard on Cloudflare

Most of the numbers are also on a dashboard named **smurg** in the Cloudflare account, made before the page: Cloudflare's dashboard, Observability, Dashboards, `smurg` (it is also in the Dashboard picker on the
Metrics tab of every Worker). It follows the page's time range, and the Dashboards page has a **Live refresh**
button; a data point shows up one to two minutes after it was written. It was made by hand in Cloudflare's
dashboard on 2026-12-22 and lives in the account, not in this repository: a deploy does not change it.

| Section | Panels |
| --- | --- |
| Sign-ups and use (relay) | accounts ever seen, active accounts, new accounts, computers and browsers connected, workspaces connected to; over time: events by kind, active accounts, connections by client; lists: smurg versions, connections by role |
| Visits to smurg.ai (site) | page views by browsers, by bots and other programs, Web Analytics page views; over time: page views by client, Web Analytics views by device; lists: pages, linking sites, sources (`?ref=`), countries |
| Installs | installer fetched by curl, wget or PowerShell, installer opened by a browser or bot, programs downloaded; over time: installer fetched by file; lists: installer by program, download buttons by file |
| Free limit | Worker requests of the whole account (the limit is 100,000 a day), requests by Worker over time |

Not on it, so use the command: the files downloaded from GitHub's releases, the accounts active in 7 and 30
days whatever the page's time range is, the workspaces with two or more accounts, and the edge's visitors.

Every panel is one SQL query on Cloudflare's Analytics SQL API (beta), which reads the two datasets as
`events.analyticsEngine.smurg_relay` and `events.analyticsEngine.smurg_site`, Web Analytics as
`events.rumPageloadEvents` and the Workers' requests as `events.workersInvocations`. To add or change one: a
Worker's Metrics tab, the dashboard `smurg`, Edit, Add panel, Build panel, SQL, and Save. For example:

```sql
-- a number: computers that connected
SELECT COUNT(DISTINCT blob6) AS computers
FROM events.analyticsEngine.smurg_relay
WHERE blob1 = 'connect' AND blob3 = 'computer'

-- over time: page views by client
SELECT toStartOfInterval(timestamp, INTERVAL '{{interval}}' SECOND) AS t, blob5 AS client, COUNT(*) AS views
FROM events.analyticsEngine.smurg_site
WHERE blob1 = 'page'
GROUP BY t, client
ORDER BY t DESC
LIMIT 10000
```

What differs from the queries of `scripts/stats.mjs`, which uses Analytics Engine's own SQL API: the page adds
the time range itself; `COUNT(*)` already weighs by the sampling, so no `_sample_interval`; `max()` is refused on
these datasets, `APPROX_MAX(double1)` gives the accounts ever seen; and `{{filters}}`, which stands for the page's
filters such as the Worker whose Metrics tab is open, is left out: the panels are about the whole account and say
"Not filtered by Worker". A new panel lands on a row of its own: Move earlier or Move later in its menu lays the
section out again.

## Limits to know

- **Three months.** Cloudflare keeps Analytics Engine data points about three months, and at most 90 days can be
  asked for. Only `accounts ever seen` and GitHub's totals go back further. For a longer history, the page
  keeps the totals of each day from 2026-12-22 on.
- **The free limit.** One page view of smurg.ai is one Worker request, and Workers Free allows 100,000 a day for
  the whole account, relay included. The command's last table shows each day's use. Past the limit the relay
  stops until midnight UTC; `crates/smurg-site-worker/wrangler.toml` says what to do before that.
- **Scanners.** A new host name of smurg.ai appears in the public list of certificates, and scanners come within
  minutes, many with a browser's `User-Agent`: about 50 page views on 2026-12-25 are from that (`stats.smurg.ai`).
- **Sampling.** Analytics Engine samples when a dataset gets very many points; the command weighs its sums by
  `_sample_interval`, and its distinct counts would then be low. At smurg's size nothing is sampled.
- **A relay of your own** counts nothing unless its `wrangler.toml` has the `STATS` dataset; the dev relay
  (`smurg-relay-dev`) never counts. A site of your own: see `apps/site/README.md`.
