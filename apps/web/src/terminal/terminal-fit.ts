// How big a terminal is and how it fits its pane (pure; the idea of the legacy web app's terminal-fit.ts).
//  - A session on THIS machine: the PTY follows the pane it is used in (columns and rows that fit; when another
//    window of the person set the size, this one renders at that size like a remote one: terminal-sizing.ts),
//    never below a floor the program needs (CLAUDE_FLOOR below; a shell re-flows, so only the daemon's clamp).
//    Below the floor the PTY keeps the floor and the terminal is scaled down to fit instead; the other dimension
//    is then counted in scaled cells, so the scaled terminal fills the pane (0.8.1 counted rows at scale 1: a pane
//    scaled to 0.6 stayed 40% empty).
//  - A session on another machine: the PTY size is the owner's; the terminal renders at that size and is scaled
//    to fit the pane (never above 1.25x, so a small remote terminal does not turn into a poster).
import type { SessionKind } from '../api/generated/index.ts';

export interface TerminalSize {
  readonly cols: number;
  readonly rows: number;
}

export const PTY_MIN: TerminalSize = { cols: 20, rows: 5 };
export const PTY_MAX: TerminalSize = { cols: 500, rows: 200 };
/**
 * Claude Code's floor. Its interface re-flows to the width it gets (only its diff panel asks for 110 columns, and
 * says so); 80 x 24 was the size it was first verified at, not a limit it has. 62 columns keep a pane of 47 columns
 * of room (two panes and a side panel, in the first real-window test) at a scale of about 0.76, where 80 made it
 * 0.59 and hard to read. Not below 60.
 */
export const CLAUDE_FLOOR: TerminalSize = { cols: 62, rows: 24 };
export const SIZE_FLOOR: Record<SessionKind, TerminalSize> = { claude: CLAUDE_FLOOR, shell: PTY_MIN };
export const MAX_UPSCALE = 1.25;

export interface PaneGeometry {
  /** The room the terminal has in its pane, in CSS px: the pane's box less its padding (contentBox). */
  readonly width: number;
  readonly height: number;
  /** One character cell. */
  readonly cellWidth: number;
  readonly cellHeight: number;
  /** Room kept for the terminal's scrollbar on the right (SCROLLBAR_GUTTER). */
  readonly reserveX: number;
}

export interface Box {
  readonly width: number;
  readonly height: number;
}

export interface Padding {
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
  readonly left: number;
}

/**
 * The scrollbar xterm.js draws over the right edge of its element (14 px, its DEFAULT_SCROLL_BAR_WIDTH, as long as
 * no overview ruler is set). The view keeps this much room right of the cells (xterm.ts), so the bar never covers
 * the last columns, and the fit counts it.
 */
export const SCROLLBAR_GUTTER = 14;

/**
 * The room inside a pane: its border box (getBoundingClientRect) less its padding. Counting the padding as room
 * cut off the lower part of the last row whenever the pane's height was a few px short of a whole row more.
 */
export function contentBox(box: Box, padding: Padding): Box {
  return { width: Math.max(0, box.width - padding.left - padding.right), height: Math.max(0, box.height - padding.top - padding.bottom) };
}

/** What a terminal takes at scale 1: its cells (the screen element) and the scrollbar's gutter right of them. */
export function naturalSize(screen: Box): Box {
  return { width: screen.width + SCROLLBAR_GUTTER, height: screen.height };
}

const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));

/** The PTY size this machine's pane proposes; null when it cannot be measured (hidden, not rendered yet). */
export function planLocalSize(g: PaneGeometry, kind: SessionKind): TerminalSize | null {
  if (!(g.width > 0 && g.height > 0 && g.cellWidth > 0 && g.cellHeight > 0)) return null;
  const floor = SIZE_FLOOR[kind];
  // The scale the floor forces (1 when the pane has room for it): the terminal, its gutter included, is scaled.
  const scale = Math.min(1, g.width / (floor.cols * g.cellWidth + g.reserveX), g.height / (floor.rows * g.cellHeight));
  // Columns and rows in cells of that scale, so the scaled terminal fills the pane in both directions.
  const cols = Math.floor((g.width / scale - g.reserveX) / g.cellWidth + 1e-9);
  const rows = Math.floor(g.height / scale / g.cellHeight + 1e-9);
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
