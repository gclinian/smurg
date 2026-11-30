// How big a terminal is and how it fits its pane (pure; the idea of the legacy web app's terminal-fit.ts).
//  - A session on THIS machine: the PTY follows the pane (columns and rows that fit), never below a floor the
//    program needs (Claude Code's TUI was verified at 80 x 24; a shell re-flows, so only the daemon's clamp).
//    Below the floor the PTY keeps the floor and the terminal is scaled down to fit instead.
//  - A session on another machine: the PTY size is the owner's; the terminal renders at that size and is scaled
//    to fit the pane (never above 1.25x, so a small remote terminal does not turn into a poster).
import type { SessionKind } from '../api/generated/index.ts';

export interface TerminalSize {
  readonly cols: number;
  readonly rows: number;
}

export const PTY_MIN: TerminalSize = { cols: 20, rows: 5 };
export const PTY_MAX: TerminalSize = { cols: 500, rows: 200 };
export const SIZE_FLOOR: Record<SessionKind, TerminalSize> = { claude: { cols: 80, rows: 24 }, shell: PTY_MIN };
export const MAX_UPSCALE = 1.25;

export interface PaneGeometry {
  /** The pane's content box in CSS px. */
  readonly width: number;
  readonly height: number;
  /** One character cell. */
  readonly cellWidth: number;
  readonly cellHeight: number;
  /** Room kept for the terminal's scrollbar on the right. */
  readonly reserveX: number;
}

const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));

/** The PTY size this machine's pane proposes; null when it cannot be measured (hidden, not rendered yet). */
export function planLocalSize(g: PaneGeometry, kind: SessionKind): TerminalSize | null {
  if (!(g.width > 0 && g.height > 0 && g.cellWidth > 0 && g.cellHeight > 0)) return null;
  const floor = SIZE_FLOOR[kind];
  const cols = Math.floor((g.width - g.reserveX) / g.cellWidth);
  const rows = Math.floor(g.height / g.cellHeight);
  return {
    cols: clamp(Math.max(cols, floor.cols), PTY_MIN.cols, PTY_MAX.cols),
    rows: clamp(Math.max(rows, floor.rows), PTY_MIN.rows, PTY_MAX.rows),
  };
}

/** The scale that fits a rendered terminal of `natural` CSS px into the pane. */
export function fitScale(pane: { width: number; height: number }, natural: { width: number; height: number }, allowUpscale: boolean): number {
  if (!(pane.width > 0 && pane.height > 0 && natural.width > 0 && natural.height > 0)) return 1;
  const scale = Math.min(pane.width / natural.width, pane.height / natural.height);
  return Math.min(scale, allowUpscale ? MAX_UPSCALE : 1);
}

export function sameSize(a: TerminalSize | null | undefined, b: TerminalSize | null | undefined): boolean {
  return !!a && !!b && a.cols === b.cols && a.rows === b.rows;
}
