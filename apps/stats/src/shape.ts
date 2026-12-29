// What the Worker sends the page. Only sums and counts: no hash of an account, a workspace or a computer leaves it.

export const RANGES = ['24h', '7d', '30d', '90d', 'all'] as const;
export type Range = (typeof RANGES)[number];

/** The first day with counts (UTC). Nothing before it is drawn as a zero. */
export const FIRST_DAY = '2026-12-22';

/** What is counted per hour or day. */
export const COUNTS = [
  'pages',
  'pagesOther',
  'installs',
  'installsOther',
  'programs',
  'files',
  'active',
  'fresh',
  'logins',
  'devices',
  'connects',
  'workspaces',
  'codes',
  'joins',
  'trials',
  'paid',
  'ended',
  'chargesFailed',
] as const;
export type Count = (typeof COUNTS)[number];

/** One hour or one UTC day; `t` is its start, in ISO form. */
export type Bucket = { t: string } & Record<Count, number>;

export interface Point {
  t: string;
  n: number;
}

export interface Row {
  what: string;
  n: number;
}

export type FeedKind = 'page' | 'install' | 'download' | 'new' | 'login' | 'device' | 'workspace' | 'code' | 'join' | 'plan' | 'mail';

export interface FeedItem {
  at: string;
  kind: FeedKind;
  what: string;
  /** browser, computer, curl, bot, ... */
  client: string;
  /** Two letters, or empty. */
  country: string;
}

/** `null`: that part could not be read; `failed` says which and why. */
export interface Live {
  range: Range;
  now: string;
  unit: 'hour' | 'day';
  series: Bucket[] | null;
  /** Distinct accounts in the whole range; for `all`, in 90 days (distinct accounts cannot be added up). */
  active: number | null;
  /** Accounts ever seen. */
  accounts: number | null;
  feed: FeedItem[] | null;
  failed: string[];
}

export interface Release {
  version: string;
  published: string;
  downloads: number;
  linux: number;
  macos: number;
  windows: number;
}

export interface GitHub {
  at: string;
  total: number;
  releases: Release[];
}

/** The plan now: the relay's last sums over all accounts. Null before the relay wrote any. */
export interface PlanNow {
  trial: number;
  paying: number;
  /** US cents a month, before tax and fees. */
  cents: number;
}

export interface Rest {
  range: Range;
  now: string;
  active7: number | null;
  active30: number | null;
  computers: number | null;
  browsers: number | null;
  workspaces: { active: number; shared: number } | null;
  pages: Row[] | null;
  referrers: Row[] | null;
  sources: Row[] | null;
  countries: Row[] | null;
  installs: Row[] | null;
  downloads: Row[] | null;
  versions: Row[] | null;
  plan: PlanNow | null;
  /** What happened to plans in the range, and the mails about them (`<mail>` or `<mail> failed`). */
  planEvents: Row[] | null;
  planMails: Row[] | null;
  /** Cloudflare Web Analytics' page views, per hour or day. */
  views: Point[] | null;
  /** Worker requests of the whole account, per UTC day. */
  requests: Point[] | null;
  github: GitHub | null;
  failed: string[];
}
