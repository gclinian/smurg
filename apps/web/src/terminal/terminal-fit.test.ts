import { describe, expect, it } from 'vitest';
import { CLAUDE_FLOOR, MAX_UPSCALE, PTY_MAX, SCROLLBAR_GUTTER, contentBox, fitScale, naturalSize, planLocalSize, sameSize } from './terminal-fit.ts';

const geometry = { cellWidth: 8, cellHeight: 16, reserveX: 12 };

describe('terminal size', () => {
  it('fits columns and rows to the pane', () => {
    expect(planLocalSize({ ...geometry, width: 812, height: 480 }, 'shell')).toEqual({ cols: 100, rows: 30 });
  });

  it('keeps Claude Code at its floor at least (the pane then scales the terminal down), and fills the pane', () => {
    // Too low for 24 rows: scaled by the height (0.52), and the width is counted in cells of that scale.
    expect(planLocalSize({ ...geometry, width: 300, height: 200 }, 'claude')).toEqual({ cols: 70, rows: 24 });
    expect(planLocalSize({ ...geometry, width: 300, height: 200 }, 'shell')).toEqual({ cols: 36, rows: 12 });
    expect(CLAUDE_FLOOR.cols).toBeGreaterThanOrEqual(60);
  });

  // The first real-window test: two panes and a side panel left room for 47 columns; at 80 the scale was 0.59, and
  // 40% of the pane's height stayed empty, because the rows were counted at scale 1.
  it('a narrow Claude pane: a scale of at least 0.75, and rows that fill the height at that scale', () => {
    const cell = { cellWidth: 7.8, cellHeight: 15, reserveX: SCROLLBAR_GUTTER };
    const room = { width: 47 * 7.8 + SCROLLBAR_GUTTER, height: 600 };
    const plan = planLocalSize({ ...cell, ...room }, 'claude')!;
    expect(plan.cols).toBe(CLAUDE_FLOOR.cols);
    const drawn = naturalSize({ width: plan.cols * 7.8, height: plan.rows * 15 });
    const scale = fitScale(room, drawn, false);
    expect(scale).toBeGreaterThanOrEqual(0.75);
    // Filled: the scaled terminal is within one scaled row of the pane's height, and not taller.
    expect(drawn.height * scale).toBeLessThanOrEqual(room.height + 1e-9);
    expect(room.height - drawn.height * scale).toBeLessThan(15 * scale);
    expect(drawn.width * scale).toBeLessThanOrEqual(room.width + 1e-9);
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
