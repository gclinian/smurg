import { describe, expect, it } from 'vitest';
import { MAX_UPSCALE, PTY_MAX, SCROLLBAR_GUTTER, contentBox, fitScale, naturalSize, planLocalSize, sameSize } from './terminal-fit.ts';

const geometry = { cellWidth: 8, cellHeight: 16, reserveX: 12 };

describe('terminal size', () => {
  it('fits columns and rows to the pane', () => {
    expect(planLocalSize({ ...geometry, width: 812, height: 480 }, 'shell')).toEqual({ cols: 100, rows: 30 });
  });

  it('keeps Claude Code at 80 x 24 at least (the pane then scales the terminal down)', () => {
    expect(planLocalSize({ ...geometry, width: 300, height: 200 }, 'claude')).toEqual({ cols: 80, rows: 24 });
    expect(planLocalSize({ ...geometry, width: 300, height: 200 }, 'shell')).toEqual({ cols: 36, rows: 12 });
  });

  it('stays within the daemon’s clamp and needs a measurable pane', () => {
    expect(planLocalSize({ ...geometry, width: 100_000, height: 100_000 }, 'shell')).toEqual(PTY_MAX);
    expect(planLocalSize({ ...geometry, width: 0, height: 400 }, 'shell')).toBeNull();
    expect(planLocalSize({ ...geometry, cellWidth: 0, width: 400, height: 400 }, 'shell')).toBeNull();
  });

  it('scales a remote terminal to fit, up to a limit', () => {
    expect(fitScale({ width: 400, height: 300 }, { width: 800, height: 400 }, true)).toBe(0.5);
    expect(fitScale({ width: 2000, height: 2000 }, { width: 800, height: 400 }, true)).toBe(MAX_UPSCALE);
    expect(fitScale({ width: 2000, height: 2000 }, { width: 800, height: 400 }, false)).toBe(1);
    expect(fitScale({ width: 0, height: 0 }, { width: 800, height: 400 }, true)).toBe(1);
  });

  // Measured in Chrome (2x): a pane-body of 593.5 x 650 px with 6 px padding on top and 8 px on the left, cells of
  // 5.66 x 21.5 px. 0.8.1 counted the padding as room (30 rows: 645 px in 644) and kept 12 px for the 8 px of padding
  // and the 14 px scrollbar, so the last row was cut, and the bar covered the last columns.
  it('fits the rows and the columns with the scrollbar into the room inside the padding', () => {
    const room = contentBox({ width: 593.5, height: 650 }, { top: 6, right: 0, bottom: 0, left: 8 });
    expect(room).toEqual({ width: 585.5, height: 644 });
    const plan = planLocalSize({ width: room.width, height: room.height, cellWidth: 5.66, cellHeight: 21.5, reserveX: SCROLLBAR_GUTTER }, 'shell');
    expect(plan).toEqual({ cols: 100, rows: 29 });
    const drawn = naturalSize({ width: (plan?.cols ?? 0) * 5.66, height: (plan?.rows ?? 0) * 21.5 });
    expect(drawn.width).toBeLessThanOrEqual(room.width);
    expect(drawn.height).toBeLessThanOrEqual(room.height);
    expect(fitScale(room, drawn, false)).toBe(1);
  });

  it('scales a terminal kept at its floor so that its cells and the scrollbar fit the room, not the padded box', () => {
    const room = contentBox({ width: 413.5, height: 434.83 }, { top: 6, right: 0, bottom: 0, left: 8 });
    const drawn = naturalSize({ width: 80 * 6.5, height: 24 * 21.5 });
    const scale = fitScale(room, drawn, false);
    expect(drawn.width * scale).toBeLessThanOrEqual(room.width + 1e-9);
    expect(drawn.height * scale).toBeLessThanOrEqual(room.height + 1e-9);
  });

  it('compares sizes', () => {
    expect(sameSize({ cols: 1, rows: 2 }, { cols: 1, rows: 2 })).toBe(true);
    expect(sameSize({ cols: 1, rows: 2 }, null)).toBe(false);
  });
});
