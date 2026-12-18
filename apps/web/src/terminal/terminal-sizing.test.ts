import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalSize } from './terminal-fit.ts';
import { CLAIM_DEBOUNCE_MS, REDRAW_DEBOUNCE_MS, SETTLE_MS, TerminalSizing } from './terminal-sizing.ts';

const BIG: TerminalSize = { cols: 146, rows: 41 };
const SMALL: TerminalSize = { cols: 77, rows: 25 };
const START: TerminalSize = { cols: 120, rows: 40 };

/** A view and its machine: what the view was told to do, and the requests it has not answered yet. */
function stage() {
  const log: string[] = [];
  const answers: Array<() => void> = [];
  const sizing = new TerminalSizing({
    resizeView: (size) => log.push(`view ${size.cols}x${size.rows}`),
    ask: (size) => {
      log.push(`ask ${size.cols}x${size.rows}`);
      return new Promise<void>((resolve) => answers.push(resolve));
    },
    redraw: () => log.push('redraw'),
  });
  /** The machine answers the oldest request. */
  const answer = async (): Promise<void> => {
    answers.shift()?.();
    await Promise.resolve();
    await Promise.resolve();
  };
  /** What happened since the last look. */
  const seen = (): string[] => log.splice(0);
  return { sizing, answer, seen };
}

/** A pane that has taken its fit, and the machine has said so. */
async function fitted(plan: TerminalSize) {
  const s = stage();
  s.sizing.announced(START);
  s.sizing.planned(plan);
  vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
  s.sizing.announced(plan);
  await s.answer();
  vi.advanceTimersByTime(SETTLE_MS);
  s.seen();
  return s;
}

describe('a terminal view and its size', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('renders at the size the machine announces', () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    expect(seen()).toEqual(['view 120x40']);
    sizing.announced(START);
    expect(seen()).toEqual([]);
  });

  it("asks for the pane's fit once the pane rests, the view first", () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    seen();
    sizing.planned(SMALL);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS - 1);
    // The window's edge is still dragged.
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS - 1);
    expect(seen()).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(seen()).toEqual(['view 146x41', 'ask 146x41']);
  });

  it('a pane measured again at every frame still asks (the delay is not started again)', () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    seen();
    for (let t = 0; t < CLAIM_DEBOUNCE_MS; t += 16) {
      sizing.planned(BIG);
      vi.advanceTimersByTime(16);
    }
    expect(seen()).toEqual(['view 146x41', 'ask 146x41']);
  });

  it('asks nothing when the terminal already has the fit', () => {
    const { sizing, seen } = stage();
    sizing.announced(BIG);
    seen();
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
    expect(seen()).toEqual([]);
    expect(sizing.foreign).toBe(false);
  });

  // The page in a second browser of the same person, or `smurg attach`: each sets the size. 0.11.0 kept its own
  // size here, and a list the agent opened over its input box was drawn all over the screen.
  it('follows a size another view set, takes a fresh snapshot, and does not take the size back', async () => {
    const { sizing, seen } = await fitted(BIG);
    sizing.announced(SMALL);
    expect(seen()).toEqual(['view 77x25']);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['redraw']);
    expect(sizing.foreign).toBe(true);
    // Every frame measures the pane: the fit is the one it asked for before, so it asks nothing.
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS * 3);
    expect(seen()).toEqual([]);
  });

  it('takes the size back when the person uses the pane', async () => {
    const { sizing, seen, answer } = await fitted(BIG);
    sizing.announced(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    seen();
    sizing.take();
    expect(seen()).toEqual(['view 146x41', 'ask 146x41']);
    expect(sizing.foreign).toBe(false);
    // Typing on: nothing more to ask.
    sizing.take();
    sizing.take();
    expect(seen()).toEqual([]);
    sizing.announced(BIG);
    await answer();
    vi.advanceTimersByTime(SETTLE_MS);
    expect(seen()).toEqual([]);
  });

  it("takes the size back when the pane's room changes", async () => {
    const { sizing, seen } = await fitted(BIG);
    sizing.announced(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    seen();
    const narrower = { cols: 140, rows: 41 };
    sizing.planned(narrower);
    expect(sizing.foreign).toBe(false);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
    expect(seen()).toEqual(['view 140x41', 'ask 140x41']);
  });

  it('two sizes that follow each other take one snapshot', async () => {
    const { sizing, seen } = await fitted(BIG);
    sizing.announced(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS - 1);
    sizing.announced({ cols: 80, rows: 25 });
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['view 77x25', 'view 80x25', 'redraw']);
  });

  // Through the relay the attach answer takes longer than the pane's delay: it was sent before the pane's own
  // request and arrives after it, with the size the screen had then. 0.11.0 set the view to that size and kept it.
  it('an attach answer older than its own request does not keep the view at the old size', async () => {
    const { sizing, seen, answer } = stage();
    sizing.announced(START);
    sizing.attaching();
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
    expect(seen()).toEqual(['view 120x40', 'view 146x41', 'ask 146x41']);
    // The answer of the attach: the screen at the size before the request (the pane has reset its view to it).
    sizing.snapshot(START);
    expect(seen()).toEqual([]);
    sizing.announced(BIG);
    await answer();
    expect(seen()).toEqual([]);
    vi.advanceTimersByTime(SETTLE_MS);
    expect(seen()).toEqual(['view 146x41']);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['redraw']);
    // The fresh snapshot is of the size asked for.
    sizing.attaching();
    sizing.snapshot(BIG);
    vi.advanceTimersByTime(SETTLE_MS + REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual([]);
    expect(sizing.foreign).toBe(false);
  });

  it('an announcement that is late after an own request: the fresh snapshot is the newest word', async () => {
    const { sizing, seen, answer } = stage();
    sizing.announced(START);
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
    await answer();
    seen();
    // Nothing announced yet: the view goes back to what is known, and asks for the screen.
    vi.advanceTimersByTime(SETTLE_MS);
    expect(seen()).toEqual(['view 120x40']);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['redraw']);
    sizing.attaching();
    sizing.snapshot(BIG);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    // The pane has reset its view to the snapshot's size: nothing more to do, and no snapshot again.
    expect(seen()).toEqual([]);
    sizing.announced(BIG);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual([]);
  });

  it('a snapshot of another size than announced, with nothing new in between, is believed', () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    seen();
    sizing.attaching();
    sizing.snapshot(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual([]);
  });

  it('a snapshot that crossed an announcement keeps to the announcement and asks for the screen again', () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    seen();
    sizing.attaching();
    sizing.announced(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['view 77x25', 'redraw']);
    // The answer of the first attach, drawn at the size before.
    sizing.snapshot(START);
    expect(seen()).toEqual(['view 77x25']);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual(['redraw']);
  });

  it('a view of another machine only follows', () => {
    const { sizing, seen } = stage();
    sizing.announced(START);
    sizing.take();
    sizing.announced(SMALL);
    vi.advanceTimersByTime(REDRAW_DEBOUNCE_MS + CLAIM_DEBOUNCE_MS);
    expect(seen()).toEqual(['view 120x40', 'view 77x25', 'redraw']);
    expect(sizing.foreign).toBe(false);
  });

  it('does nothing after it is disposed', async () => {
    const { sizing, seen, answer } = stage();
    sizing.announced(START);
    sizing.planned(BIG);
    vi.advanceTimersByTime(CLAIM_DEBOUNCE_MS);
    seen();
    sizing.dispose();
    await answer();
    sizing.announced(SMALL);
    sizing.take();
    vi.advanceTimersByTime(SETTLE_MS + REDRAW_DEBOUNCE_MS);
    expect(seen()).toEqual([]);
  });
});
