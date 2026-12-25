// Loads the numbers, draws them, and keeps them fresh while somebody looks: what changes by the minute every minute,
// the rest every five. A hidden tab asks nothing (each question costs queries and a request of the free limit).

import { countReleases, RELEASES_URL } from '../src/github.ts';
import { RANGES, type Live, type Range, type Rest } from '../src/shape.ts';
import { tooltips } from './charts.ts';
import { pickLang, translator } from './strings.ts';
import { render, type State } from './view.ts';

const LIVE_EVERY = 60_000;
const REST_EVERY = 5 * 60_000;
/** From then on GitHub's counts of the Worker are too old. */
const GITHUB_OLD = 2 * 3_600_000;

const app = document.getElementById('app') as HTMLElement;
const saved = (key: string): string | null => {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
};
const save = (key: string, value: string): void => {
  try {
    localStorage.setItem(key, value);
  } catch {
    // A browser that stores nothing: the choice lasts until the page is closed.
  }
};

const state: State = {
  lang: pickLang(saved('lang'), navigator.languages),
  range: RANGES.find((r) => r === saved('range')) ?? '7d',
  live: null,
  rest: null,
  trouble: false,
  open: false,
  width: 480,
};
let liveAt = 0;
let restAt = 0;

/** One chart's width: half of the page, or all of it when the cards stand on top of each other. */
function chartWidth(): number {
  const page = Math.min(1120, document.documentElement.clientWidth) - 32;
  return Math.max(240, (page >= 2 * 340 + 14 ? (page - 14) / 2 : page) - 34);
}

function draw(): void {
  state.width = chartWidth();
  document.documentElement.lang = state.lang;
  document.title = translator(state.lang)('title');
  // The focus stays where it was, although every element is new.
  const buttons = [...app.querySelectorAll('button, summary')];
  const focused = buttons.indexOf(document.activeElement as Element);
  const table = app.querySelector('.scroll')?.scrollLeft ?? 0;
  app.replaceChildren(...render(state, actions));
  const next = app.querySelector('.scroll');
  if (next) next.scrollLeft = table;
  const now = app.querySelectorAll<HTMLElement>('button, summary');
  if (focused >= 0 && now.length === buttons.length) now[focused]?.focus({ preventScroll: true });
}

async function ask<T>(part: 'live' | 'rest', range: Range): Promise<T> {
  // With this header Access answers 401 when the login has run out, instead of sending the request to its login page.
  const res = await fetch(`/api/${part}?range=${range}`, { headers: { 'X-Requested-With': 'XMLHttpRequest' } });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return (await res.json()) as T;
}

/** GitHub's counts from this browser, when it refused the Worker (src/github.ts). Kept for as long as the page is open. */
let ownGitHub: Rest['github'] = null;
async function withGitHub(rest: Rest): Promise<Rest> {
  const fresh = (g: Rest['github']): boolean => g !== null && Date.now() - Date.parse(g.at) < GITHUB_OLD;
  if (fresh(rest.github)) return rest;
  if (!fresh(ownGitHub)) {
    try {
      const res = await fetch(RELEASES_URL, { headers: { Accept: 'application/vnd.github+json' } });
      if (res.ok) ownGitHub = countReleases(await res.json(), new Date().toISOString());
    } catch {
      // Neither way: the page shows the older counts, or that there are none.
    }
  }
  return ownGitHub ? { ...rest, github: ownGitHub, failed: rest.failed.filter((f) => !f.startsWith('github:')) } : rest;
}

async function load(force = false): Promise<void> {
  if (document.hidden) return;
  const range = state.range;
  const now = Date.now();
  const work: Promise<void>[] = [];
  const got = (put: () => void): void => {
    if (range !== state.range) return;
    put();
    draw();
  };
  if (force || now - liveAt >= LIVE_EVERY) {
    liveAt = now;
    work.push(ask<Live>('live', range).then((v) => got(() => ((state.live = v), (state.trouble = false)))));
  }
  if (force || now - restAt >= REST_EVERY) {
    restAt = now;
    work.push(ask<Rest>('rest', range).then(withGitHub).then((v) => got(() => (state.rest = v))));
  }
  const results = await Promise.allSettled(work);
  if (range === state.range && results.some((r) => r.status === 'rejected')) {
    // Again with the next minute's question, not at once.
    restAt = now - REST_EVERY + LIVE_EVERY;
    state.trouble = true;
    draw();
  }
}

const actions = {
  range(range: Range): void {
    save('range', range);
    state.range = range;
    state.live = null;
    state.rest = null;
    draw();
    void load(true);
  },
  lang(): void {
    state.lang = state.lang === 'en' ? 'zh-TW' : 'en';
    save('lang', state.lang);
    draw();
  },
  reload: (): void => location.reload(),
  open(open: boolean): void {
    state.open = open;
  },
};

tooltips(document.body);
draw();
void load(true);
setInterval(() => void load(), 5_000);
document.addEventListener('visibilitychange', () => void load());
window.addEventListener('resize', () => {
  if (chartWidth() !== state.width) draw();
});
