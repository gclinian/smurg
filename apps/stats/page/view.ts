// The whole page from the two answers of the Worker. A `null` in them is a part that could not be read: it shows a
// dash, never a zero.

import { FIRST_DAY, RANGES, type Bucket, type Live, type Point, type Range, type Rest, type Row } from '../src/shape.ts';
import { bar, bars, columns, type Column } from './charts.ts';
import { h } from './dom.ts';
import { STRINGS, translator, type Key, type Lang } from './strings.ts';

export const FREE_REQUESTS_A_DAY = 100_000;
const WEEK_FROM = 100;

export interface State {
  lang: Lang;
  range: Range;
  live: Live | null;
  rest: Rest | null;
  /** The last try did not bring the numbers. */
  trouble: boolean;
  open: boolean;
  width: number;
}

export interface Actions {
  range(range: Range): void;
  lang(): void;
  reload(): void;
  open(open: boolean): void;
}

const add = (rows: Bucket[], key: keyof Omit<Bucket, 't'>): number => rows.reduce((n, r) => n + r[key], 0);

/** Days to weeks once there are too many for one column each. Accounts are not added up: the busiest day counts. */
export function weeks(rows: Bucket[]): Bucket[] {
  const out: Bucket[] = [];
  for (const row of rows) {
    const last = out.at(-1);
    if (!last || Date.parse(row.t) - Date.parse(last.t) >= 7 * 86_400_000) {
      out.push({ ...row });
      continue;
    }
    for (const key of Object.keys(row) as (keyof Bucket)[]) {
      if (key === 't') continue;
      last[key] = key === 'active' ? Math.max(last.active, row.active) : last[key] + row[key];
    }
  }
  return out;
}

export function render(state: State, act: Actions): HTMLElement[] {
  const { lang, range, live, rest } = state;
  const t = translator(lang);
  const n = (v: number | null | undefined): string => (v === null || v === undefined ? '—' : v.toLocaleString('en'));
  const hourly = range === '24h';
  // An hour is told in the reader's time, a day is a UTC day.
  const when = (iso: string): string =>
    hourly
      ? new Date(iso).toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit', hour12: false })
      : new Date(iso).toLocaleDateString(lang, { month: 'numeric', day: 'numeric', timeZone: 'UTC' });
  const stamp = (iso: string): string => {
    const at = new Date(iso);
    const time = at.toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit', hour12: false });
    return at.toDateString() === new Date().toDateString() ? time : `${at.toLocaleDateString(lang, { month: 'numeric', day: 'numeric' })} ${time}`;
  };
  const country = (code: string): string => {
    try {
      return /^[A-Z]{2}$/.test(code) ? (new Intl.DisplayNames([lang], { type: 'region' }).of(code) ?? code) : code || t('none');
    } catch {
      return code;
    }
  };
  const card = (title: string, note: string | null, ...body: (Node | string | null)[]): HTMLElement =>
    h('section', { class: 'card' }, h('h2', {}, title), note === null ? null : h('p', { class: 'sub' }, note), ...body);
  const legend = (...names: string[]): HTMLElement =>
    h('div', { class: 'legend' }, ...names.map((name, i) => h('span', {}, h('i', { class: `key k${i + 1}` }), name)));
  const list = (rows: Row[] | null | undefined, name = (what: string): string => what): HTMLElement => {
    if (!rows) return h('p', { class: 'empty' }, '—');
    if (rows.length === 0) return h('p', { class: 'empty' }, t('nothing'));
    return bars(rows.map((r) => ({ name: name(r.what), values: [r.n] })));
  };

  const series = live?.series ?? null;
  const total = (key: keyof Omit<Bucket, 't'>): number | null => (series ? add(series, key) : null);

  const header = h(
    'header',
    {},
    h('h1', {}, t('title')),
    h(
      'span',
      { class: state.trouble ? 'live late' : 'live', role: 'status' },
      h('i', { class: 'dot' }),
      live ? `${t(state.trouble ? 'paused' : 'live')} · ${t('updated', { when: stamp(live.now) })}` : t('loading'),
    ),
    h(
      'div',
      { class: 'tools' },
      h(
        'div',
        { class: 'ranges', role: 'group' },
        ...RANGES.map((r) => h('button', { type: 'button', 'aria-pressed': r === range ? 'true' : 'false', click: () => act.range(r) }, t(`r${r}` as Key))),
      ),
      h('button', { type: 'button', class: 'lang', click: act.lang }, t('otherLanguage')),
    ),
  );

  const failed = [...new Set([...(live?.failed ?? []), ...(rest?.failed ?? [])])];
  const problems = [
    state.trouble ? h('section', { class: 'card problem', role: 'alert' }, t('signedOut'), h('button', { type: 'button', class: 'again', click: act.reload }, t('reload'))) : null,
    failed.length ? h('section', { class: 'card problem' }, t('failed', { parts: failed.join(', ') })) : null,
  ].filter((e) => e !== null);

  const visits = total('pages');
  const startsWithTheCount = series?.[0]?.t.slice(0, 10) === FIRST_DAY;
  const step = (value: number | null, title: string, note: string): HTMLElement =>
    h('div', {}, h('div', { class: 'value' }, n(value)), h('div', { class: 'track' }, bar([value ?? 0], Math.max(visits ?? 1, value ?? 1))), h('div', {}, title), h('div', { class: 'note' }, note));
  const steps = card(
    t('steps'),
    t('stepsNote'),
    h(
      'div',
      { class: 'steps' },
      step(visits, t('pageViews'), t('byBrowsers')),
      step(total('installs'), t('installs'), t('byInstallers')),
      step(total('fresh'), t('newAccounts'), t(startsWithTheCount ? 'firstSeenOld' : 'firstSeen')),
      step(live?.active ?? null, t('activeAccounts'), t(range === 'all' ? 'in90' : 'inRange')),
    ),
  );

  const tile = (title: string, value: number | null | undefined, note: string): HTMLElement =>
    h('div', {}, h('div', { class: 'note' }, title), h('div', { class: 'value' }, n(value)), h('div', { class: 'note' }, note));
  const tiles = h(
    'section',
    { class: 'card tiles' },
    tile(t('accountsEver'), live?.accounts, t('activeSpans', { week: n(rest?.active7), month: n(rest?.active30) })),
    tile(t('computers'), rest?.computers, t('andBrowsers', { n: n(rest?.browsers) })),
    tile(t('workspaces'), rest?.workspaces?.active, t('shared', { n: n(rest?.workspaces?.shared) })),
    tile(t('githubTotal'), rest?.github?.total, t('githubNote')),
  );

  const plan = rest?.plan;
  // Before the relay's plan starts there is nothing to show, and no row of dashes.
  const plans = plan
    ? h(
        'section',
        { class: 'card tiles' },
        tile(t('inTrial'), plan.trial, t('trialsStarted', { n: n(total('trials')) })),
        tile(t('paying'), plan.paying, t('payingChange', { more: n(total('paid')), fewer: n(total('ended')) })),
        tile(t('monthly'), Math.round(plan.cents / 100), t('monthlyNote')),
        tile(t('chargesFailed'), total('chargesFailed'), t('inRange')),
      )
    : null;

  const byWeek = (series?.length ?? 0) > WEEK_FROM;
  const drawn = series && byWeek ? weeks(series) : series;
  const chart = (title: string, make: (b: Bucket) => Column): Node => (drawn ? columns(state.width, drawn.map(make), title) : h('p', { class: 'empty' }, '—'));
  const charts = h(
    'div',
    { class: 'two' },
    card(
      t('viewsChart'),
      null,
      legend(t('browsers'), t('bots')),
      chart(t('viewsChart'), (b) => ({
        label: when(b.t),
        values: [b.pages, b.pagesOther],
        tip: `${when(b.t)} · ${t('browsers')} ${n(b.pages)} · ${t('bots')} ${n(b.pagesOther)}`,
      })),
    ),
    card(
      t('activeChart'),
      null,
      h('div', { class: 'legend' }, t(byWeek ? 'activeChartWeeks' : 'activeChartNote')),
      chart(t('activeChart'), (b) => ({ label: when(b.t), values: [b.active], tip: `${when(b.t)} · ${t('activeAccounts')} ${n(b.active)}` })),
    ),
  );

  const planEvent = (what: string): string => (`plan_${what}` in STRINGS.en ? t(`plan_${what}` as Key) : what);
  const planMail = (what: string): string => what.replace(/ failed$/, ` · ${t('mailFailed')}`).replaceAll('_', ' ');
  const client = (name: string): string => ((['browser', 'computer', 'bot', 'other', 'none'] as string[]).includes(name) ? t(name as Key) : name);
  const feed = live?.feed;
  const latest = card(
    t('feed'),
    t('feedNote'),
    !feed
      ? h('p', { class: 'empty' }, '—')
      : feed.length === 0
        ? h('p', { class: 'empty' }, t('feedEmpty'))
        : h(
            'div',
            {},
            ...feed.map((e) =>
              h(
                'div',
                { class: 'event' },
                h('time', { datetime: e.at }, stamp(e.at)),
                h('span', { class: 'what' }, h('b', {}, t(e.kind)), e.kind === 'plan' ? planEvent(e.what) : e.kind === 'mail' ? planMail(e.what) : e.what),
                h('span', { class: 'who' }, [e.country ? country(e.country) : '', e.client === 'browser' && e.country ? '' : client(e.client)].filter(Boolean).join(' · ')),
              ),
            ),
          ),
  );
  const releases = card(
    t('releases'),
    null,
    legend('Linux', 'macOS', 'Windows'),
    rest?.github
      ? bars(
          rest.github.releases.slice(0, 9).map((r) => ({
            name: r.version,
            values: [r.linux, r.macos, r.windows],
            tip: `${r.version} (${r.published}) · Linux ${r.linux} · macOS ${r.macos} · Windows ${r.windows}`,
          })),
        )
      : h('p', { class: 'empty' }, '—'),
  );

  const requests = rest?.requests ?? null;
  const most = requests ? Math.max(0, ...requests.map((p) => p.n)) : null;
  const share = most === null ? '—' : `${((most / FREE_REQUESTS_A_DAY) * 100).toFixed(1)}%`;
  const today = requests?.find((p) => p.t.slice(0, 10) === rest?.now.slice(0, 10))?.n ?? (requests ? 0 : null);
  const lists = h(
    'div',
    { class: 'three' },
    card(t('from'), t('fromNote'), list(rest?.referrers, (host) => host.replace(/^www\./, ''))),
    card(t('countries'), t('countriesNote'), list(rest?.countries, country)),
    card(
      t('limit'),
      t('limitNote', { limit: n(FREE_REQUESTS_A_DAY) }),
      h('div', { class: 'value' }, n(most)),
      h('div', { class: 'track' }, bar([most ?? 0], FREE_REQUESTS_A_DAY)),
      h('div', { class: 'note' }, t('limitMost', { share, today: n(today) })),
    ),
  );

  const point = (points: Point[] | null | undefined, at: string): string => (points ? n(points.find((p) => p.t === at)?.n ?? 0) : '—');
  const heads: Key[] = ['time', 'tViews', 'tBots', 'tAnalytics', 'tInstalls', 'tPrograms', 'tActive', 'tNew', 'tLogins', 'tConnects', 'tWorkspaces', 'tCodes', 'tJoins', 'tTrials', 'tPaid', 'tEnded'];
  const cells = (b: Bucket): string[] => [
    when(b.t),
    n(b.pages),
    n(b.pagesOther),
    point(rest?.views, b.t),
    n(b.installs),
    n(b.programs),
    n(b.active),
    n(b.fresh),
    n(b.logins),
    n(b.connects),
    n(b.workspaces),
    n(b.codes),
    n(b.joins),
    n(b.trials),
    n(b.paid),
    n(b.ended),
    // The limit is per UTC day: there is no number for an hour.
    ...(hourly ? [] : [point(requests, b.t)]),
  ];
  const small = (title: string, rows: Row[] | null | undefined): HTMLElement => h('div', {}, h('h3', {}, title), list(rows));
  const more = h(
    'details',
    { class: 'card', open: state.open, toggle: (e) => act.open((e.target as HTMLDetailsElement).open) },
    h('summary', {}, t('details')),
    h(
      'div',
      { class: 'three small' },
      small(t('pages'), rest?.pages),
      small(t('installers'), rest?.installs),
      small(t('downloads'), rest?.downloads),
      small(t('sources'), rest?.sources),
      small(t('versions'), rest?.versions),
      ...(plan ? [small(t('planEvents'), rest?.planEvents?.map((r) => ({ ...r, what: planEvent(r.what) }))), small(t('planMails'), rest?.planMails?.map((r) => ({ ...r, what: planMail(r.what) })))] : []),
    ),
    h('p', { class: 'sub' }, t('tableNote', { first: FIRST_DAY })),
    h(
      'div',
      { class: 'scroll' },
      h(
        'table',
        {},
        h('thead', {}, h('tr', {}, ...[...heads, ...(hourly ? [] : (['tRequests'] as Key[]))].map((k) => h('th', { scope: 'col' }, t(k))))),
        h('tbody', {}, ...[...(series ?? [])].reverse().map((b) => h('tr', {}, ...cells(b).map((c) => h('td', {}, c))))),
      ),
    ),
  );

  return [header, ...problems, steps, tiles, ...(plans ? [plans] : []), charts, h('div', { class: 'two' }, latest, releases), lists, more];
}
