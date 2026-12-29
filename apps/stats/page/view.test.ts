// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { COUNTS, type Bucket, type Count, type Live, type Rest } from '../src/shape.ts';
import { columns, labelled, ticks } from './charts.ts';
import { pickLang, STRINGS } from './strings.ts';
import { render, weeks, type State } from './view.ts';

const bucket = (t: string, some: Partial<Record<Count, number>> = {}): Bucket => ({ t, ...(Object.fromEntries(COUNTS.map((c) => [c, 0])) as Record<Count, number>), ...some });
const live = (over: Partial<Live> = {}): Live => ({
  range: '7d',
  now: '2027-01-05T09:20:00.000Z',
  unit: 'day',
  series: [bucket('2027-01-04T00:00:00.000Z', { pages: 1200, active: 4 }), bucket('2027-01-05T00:00:00.000Z', { pages: 34, active: 5, fresh: 1 })],
  active: 6,
  accounts: 8,
  feed: [{ at: '2027-01-05T09:00:00.000Z', kind: 'install', what: '/install.sh', client: 'curl', country: 'SG' }],
  failed: [],
  ...over,
});
const rest = (over: Partial<Rest> = {}): Rest => ({
  range: '7d', now: '2027-01-05T09:20:00.000Z', active7: 6, active30: 7, computers: 9, browsers: 3, workspaces: { active: 6, shared: 2 }, pages: [], referrers: [], sources: [],
  countries: [{ what: 'TW', n: 3 }, { what: '', n: 1 }], installs: [], downloads: [], versions: [], plan: null, planEvents: [], planMails: [], views: [], requests: [{ t: '2027-01-04T00:00:00.000Z', n: 700 }], github: null, failed: [], ...over,
});
const state = (over: Partial<State> = {}): State => ({ lang: 'en', range: '7d', live: live(), rest: rest(), trouble: false, open: false, width: 480, ...over });
const actions = { range: vi.fn(), lang: vi.fn(), reload: vi.fn(), open: vi.fn() };
const draw = (over: Partial<State> = {}): HTMLElement => {
  const root = document.createElement('main');
  root.append(...render(state(over), actions));
  return root;
};

describe('the page', () => {
  it('adds up the range, but not the distinct accounts', () => {
    const values = [...draw().querySelectorAll('.steps .value')].map((e) => e.textContent);
    expect(values).toEqual(['1,234', '0', '1', '6']);
  });

  it('shows a dash for what could not be read, never a zero, and names it', () => {
    const page = draw({ live: live({ series: null, accounts: null, failed: ['series'] }), rest: rest({ failed: ['github'] }) });
    expect([...page.querySelectorAll('.steps .value')].map((e) => e.textContent)).toEqual(['—', '—', '—', '6']);
    expect(page.querySelectorAll('.tiles .value')[3]?.textContent).toBe('—');
    expect(page.querySelector('.problem')?.textContent).toContain('series, github');
  });

  it('writes what strangers sent as text', () => {
    const page = draw({ rest: rest({ referrers: [{ what: '<img src=x onerror=alert(1)>', n: 1 }] }) });
    expect(page.querySelector('img')).toBeNull();
    expect(page.textContent).toContain('<img src=x onerror=alert(1)>');
  });

  it('offers a reload when the numbers stop coming, and keeps the old ones', () => {
    const page = draw({ trouble: true });
    page.querySelector<HTMLElement>('.again')?.click();
    expect(actions.reload).toHaveBeenCalled();
    expect(page.querySelector('.steps .value')?.textContent).toBe('1,234');
  });

  it('shows the plan once the relay has one, in words', () => {
    expect(draw().textContent).not.toContain('Paying accounts');
    const page = draw({
      live: live({ feed: [{ at: '2027-01-05T09:00:00.000Z', kind: 'plan', what: 'charge_failed', client: '', country: '' }] }),
      rest: rest({ plan: { trial: 3, paying: 2, cents: 4500 }, planEvents: [{ what: 'paid', n: 2 }], planMails: [{ what: 'trial_over failed', n: 1 }] }),
    });
    expect([...page.querySelectorAll('.tiles')].map((s) => [...s.querySelectorAll('.value')].map((e) => e.textContent))[1]).toEqual(['3', '2', '45', '0']);
    expect(page.textContent).toContain('PlanCharge failed');
    expect(page.textContent).toContain('trial over · failed');
  });

  it('draws before anything is loaded', () => {
    expect(draw({ live: null, rest: null }).textContent).toContain('Loading');
  });

  it('is there in Chinese', () => {
    expect(draw({ lang: 'zh-TW' }).textContent).toContain('從造訪到使用');
    const holes = (text: string): string[] => [...text.matchAll(/\{\w+\}/g)].map((m) => m[0]).sort();
    for (const [key, text] of Object.entries(STRINGS.en)) expect(holes(STRINGS['zh-TW'][key as keyof typeof STRINGS.en]), key).toEqual(holes(text));
    expect(pickLang(null, ['zh-Hant-TW', 'en'])).toBe('zh-TW');
    expect(pickLang(null, ['de'])).toBe('en');
    expect(pickLang('en', ['zh-TW'])).toBe('en');
  });
});

describe('the charts', () => {
  it('have whole ticks that reach the highest value', () => {
    expect(ticks(0)).toEqual([0, 1]);
    expect(ticks(5)).toEqual([0, 2, 4, 6]);
    expect(ticks(112)).toEqual([0, 50, 100, 150]);
  });
  it('label the last column and keep labels apart', () => {
    expect([...labelled(24, 12, 46)].sort((a, b) => a - b)).toEqual([3, 7, 11, 15, 19, 23]);
    expect(labelled(4, 100, 46).size).toBe(4);
  });
  it('stay inside their frame with many columns and with none', () => {
    const many = columns(300, Array.from({ length: 90 }, (_, i) => ({ label: 'x', tip: '', values: [i, 1] })), 'x');
    for (const hit of many.querySelectorAll('.hit')) expect(Number(hit.getAttribute('x')) + Number(hit.getAttribute('width'))).toBeLessThanOrEqual(300.01);
    expect(columns(300, [], 'x').querySelectorAll('path')).toHaveLength(0);
  });
  it('put days into weeks: sums, and the busiest day for accounts', () => {
    const days = Array.from({ length: 10 }, (_, i) => bucket(new Date(Date.parse('2027-01-01') + i * 86_400_000).toISOString(), { pages: 2, active: i }));
    expect(weeks(days).map((w) => [w.pages, w.active])).toEqual([[14, 6], [6, 9]]);
    expect(days[0]?.pages).toBe(2);
  });
});
