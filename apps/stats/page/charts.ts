// Columns over time and bars by name, in SVG. Hovering (or touching) a mark says its numbers; the table has them too.

import { h, s } from './dom.ts';

/** The ticks of an axis from 0: whole numbers in steps of 1, 2 or 5 times a power of ten, the last at or over `max`. */
export function ticks(max: number): number[] {
  const rough = Math.max(max, 1) / 4;
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = Math.max(1, ([1, 2, 5, 10].find((m) => m * power >= rough) ?? 10) * power);
  const out = [0];
  while ((out.at(-1) as number) < Math.max(max, 1)) out.push((out.at(-1) as number) + step);
  return out;
}

/** Which columns get a label under them, so that neighbours do not touch: always the last, then backwards. */
export function labelled(count: number, slot: number, width: number): Set<number> {
  const every = Math.max(1, Math.ceil(width / slot));
  const out = new Set<number>();
  for (let i = count - 1; i >= 0; i -= every) out.add(i);
  return out;
}

export interface Column {
  label: string;
  tip: string;
  values: number[];
}

const HEIGHT = 190;
const LEFT = 36;
const TOP = 16;
const BOTTOM = 24;

/** A column with its far end rounded, from `from` up to `to` (pixels, `to` above). */
const cap = (x: number, w: number, from: number, to: number): string => {
  const r = Math.min(4, w / 2, from - to);
  return `M${x} ${from}V${to + r}q0 ${-r} ${r} ${-r}h${w - 2 * r}q${r} 0 ${r} ${r}V${from}z`;
};

export function columns(width: number, data: Column[], label: string): SVGElement {
  const max = Math.max(0, ...data.map((d) => d.values.reduce((a, b) => a + b, 0)));
  const axis = ticks(max);
  const top = axis.at(-1) as number;
  const floor = HEIGHT - BOTTOM;
  const y = (v: number): number => floor - (v / top) * (floor - TOP);
  const slot = (width - LEFT) / Math.max(1, data.length);
  const w = Math.max(1, Math.min(24, slot - 2));
  const names = labelled(data.length, slot, 46);
  const svg = s('svg', { viewBox: `0 0 ${width} ${HEIGHT}`, height: HEIGHT, role: 'img', 'aria-label': label });
  for (const v of axis) {
    svg.append(
      s('line', { class: 'grid', x1: LEFT, x2: width, y1: y(v), y2: y(v) }),
      s('text', { x: LEFT - 8, y: y(v) + 4, 'text-anchor': 'end' }, v.toLocaleString('en')),
    );
  }
  data.forEach((d, i) => {
    const x = LEFT + slot * i + (slot - w) / 2;
    const last = d.values.findLastIndex((v) => v > 0);
    let sum = 0;
    d.values.forEach((v, k) => {
      if (v <= 0) return;
      // Two pixels of ground between the parts of one column.
      const from = y(sum) - (sum > 0 ? 2 : 0);
      const to = Math.min(y(sum + v), from - 1);
      sum += v;
      svg.append(s('path', { class: `f${k + 1}`, d: k === last ? cap(x, w, from, to) : `M${x} ${from}V${to}h${w}V${from}z` }));
    });
    const middle = x + w / 2;
    if (d.values.length === 1 && data.length <= 8 && sum > 0) svg.append(s('text', { x: middle, y: y(sum) - 6, 'text-anchor': 'middle' }, String(sum)));
    if (names.has(i)) {
      const edge = i === data.length - 1 && slot < 46;
      svg.append(s('text', { x: edge ? width : middle, y: HEIGHT - 6, 'text-anchor': edge ? 'end' : 'middle' }, d.label));
    }
    svg.append(s('rect', { class: 'hit', x: LEFT + slot * i, y: 0, width: slot, height: floor, 'data-tip': d.tip }));
  });
  return svg;
}

/** One bar of parts, as wide as its share of `max`. */
export function bar(values: number[], max: number): HTMLElement {
  const out = h('span', { class: 'parts', 'aria-hidden': 'true' });
  values.forEach((v, k) => {
    if (v <= 0) return;
    const part = h('i', { class: `k${k + 1}` });
    part.style.width = `${(v / Math.max(1, max)) * 100}%`;
    out.append(part);
  });
  return out;
}

export interface BarRow {
  name: string;
  tip?: string;
  values: number[];
}

export function bars(rows: BarRow[]): HTMLElement {
  const sum = (r: BarRow): number => r.values.reduce((a, b) => a + b, 0);
  const max = Math.max(1, ...rows.map(sum));
  return h(
    'div',
    { class: 'bars' },
    ...rows.map((r) => {
      const n = sum(r).toLocaleString('en');
      return h('div', { class: 'bar', 'data-tip': r.tip ?? `${r.name}: ${n}` }, h('span', { class: 'name' }, r.name), bar(r.values, max), h('b', {}, n));
    }),
  );
}

/** One tooltip for every element with `data-tip`. */
export function tooltips(root: HTMLElement): void {
  const tip = h('div', { id: 'tip', hidden: true });
  root.append(tip);
  const show = (e: PointerEvent): void => {
    const text = e.target instanceof Element ? e.target.closest('[data-tip]')?.getAttribute('data-tip') : null;
    tip.hidden = !text;
    if (!text) return;
    tip.textContent = text;
    const room = document.documentElement.clientWidth - tip.offsetWidth - 8;
    tip.style.left = `${Math.max(4, Math.min(e.pageX + 12, room))}px`;
    tip.style.top = `${Math.max(4, e.pageY - 40)}px`;
  };
  root.addEventListener('pointermove', show);
  root.addEventListener('pointerdown', show);
}
