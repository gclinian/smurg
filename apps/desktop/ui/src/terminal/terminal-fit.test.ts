import { describe, expect, it } from 'vitest';
import { MAX_UPSCALE, PTY_MAX, fitScale, planLocalSize, sameSize } from './terminal-fit.ts';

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

  it('compares sizes', () => {
    expect(sameSize({ cols: 1, rows: 2 }, { cols: 1, rows: 2 })).toBe(true);
    expect(sameSize({ cols: 1, rows: 2 }, null)).toBe(false);
  });
});
