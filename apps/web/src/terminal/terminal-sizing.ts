// Who sets a terminal's size, and how every view of it keeps to that size (pure; TerminalPane gives it the port).
// A terminal has one size: its PTY's, on the machine it runs on. The program draws for exactly that many columns
// and rows, so a view that has another size shows its output in the wrong places (a list an agent opens over its
// input box lands all over the screen). The rules:
//  - Every view renders at the size the machine announces (SessionInfo.cols/rows, the `sessions` event) and scales
//    to its pane. This holds on the machine's own view too: the same person may have the page open in a second
//    browser, or `smurg attach` in a terminal, and each of them sets the size.
//  - The machine's own view asks for the size that fits its pane (session.resize) when the pane first shows the
//    session, when the pane's room changes, and when the person uses the pane (types, clicks, "Fit to this
//    window"). It never asks only because someone else set another size: two open windows would take the size from
//    each other without end.
//  - An answer may be older than what is known: `session.attach` answers with the size its screen was drawn at, and
//    that answer can cross this view's own request (through the relay it takes longer than the request's delay).
//    So after an own request has been answered the view waits a moment, then keeps to what the machine announces.
//  - When the size changed under what is drawn, the view takes a fresh snapshot: output for the new size may have
//    been drawn before the view knew the size (events of different kinds come in no promised order).
import { sameSize, type TerminalSize } from './terminal-fit.ts';

export interface SizingPort {
  /** Sets the view's columns and rows, in order with what is drawn. */
  resizeView(size: TerminalSize): void;
  /** `session.resize` on the session's machine; settles when it has answered. */
  ask(size: TerminalSize): Promise<unknown>;
  /** A fresh snapshot of the screen (`session.attach` without an offset). */
  redraw(): void;
  /** `foreign` may have changed. */
  changed?(): void;
}

/** A pane that changes its room (a window's edge dragged) asks once it rests. */
export const CLAIM_DEBOUNCE_MS = 120;
/** After an own request was answered: how long the machine's announcement of it may take to arrive. */
export const SETTLE_MS = 400;
/** Sizes that follow each other (the other window's edge dragged) take one snapshot. */
export const REDRAW_DEBOUNCE_MS = 150;

type Timer = ReturnType<typeof setTimeout>;

export class TerminalSizing {
  private readonly port: SizingPort;
  /** The view's size, as last set here or by a snapshot (the view itself changes in stream order, later). */
  private view: TerminalSize | null = null;
  /** The size the machine announces, or a snapshot that is newer than its last announcement. */
  private known: TerminalSize | null = null;
  /** What this view last asked for. */
  private own: TerminalSize | null = null;
  /** What fits the pane now. */
  private plan: TerminalSize | null = null;
  /** The plan the debounce waits to ask for. */
  private waiting: TerminalSize | null = null;
  private asking = 0;
  /** Counts what makes an attach answer possibly old: an announcement, an own request. */
  private epoch = 0;
  private attachEpoch = -1;
  private claimTimer: Timer | null = null;
  private settleTimer: Timer | null = null;
  private redrawTimer: Timer | null = null;
  private disposed = false;

  constructor(port: SizingPort) {
    this.port = port;
  }

  /** True when the terminal has a size another view set, not the one that fits this pane. */
  get foreign(): boolean {
    return !!this.plan && !!this.view && sameSize(this.plan, this.own) && !sameSize(this.plan, this.view);
  }

  /** The size that fits the pane (the machine's own view only; null when it cannot be measured). */
  planned(plan: TerminalSize | null): void {
    if (this.disposed || !plan) return;
    this.plan = plan;
    if (sameSize(plan, this.own)) {
      this.stopClaim();
      this.port.changed?.();
      return;
    }
    // The same plan again (every rendered frame measures): the delay runs on.
    if (sameSize(plan, this.waiting)) return;
    this.stopClaim();
    this.waiting = plan;
    this.claimTimer = setTimeout(() => this.claim(plan), CLAIM_DEBOUNCE_MS);
  }

  /** The person uses this pane: the terminal takes the size that fits it. */
  take(): void {
    if (this.disposed || !this.plan) return;
    if (sameSize(this.plan, this.view) && sameSize(this.plan, this.own)) return;
    this.claim(this.plan);
  }

  /** The machine announced the terminal's size. */
  announced(size: TerminalSize | null): void {
    if (this.disposed || !size || sameSize(size, this.known)) return;
    this.known = size;
    this.epoch++;
    this.reconcile();
  }

  /** A `session.attach` goes out: its answer is as new as what is known now. */
  attaching(): void {
    this.attachEpoch = this.epoch;
  }

  /** An attach answered with a snapshot: the view has been reset to this size and shows the screen at it. */
  snapshot(size: TerminalSize): void {
    if (this.disposed) return;
    this.view = size;
    // Nothing was announced or asked since the attach went out: the snapshot is the newest word.
    if (this.attachEpoch === this.epoch && this.asking === 0 && this.settleTimer === null) this.known = size;
    this.reconcile();
  }

  dispose(): void {
    this.disposed = true;
    this.stopClaim();
    if (this.settleTimer) clearTimeout(this.settleTimer);
    if (this.redrawTimer) clearTimeout(this.redrawTimer);
    this.settleTimer = null;
    this.redrawTimer = null;
  }

  private stopClaim(): void {
    if (this.claimTimer) clearTimeout(this.claimTimer);
    this.claimTimer = null;
    this.waiting = null;
  }

  private claim(size: TerminalSize): void {
    if (this.disposed) return;
    this.stopClaim();
    this.own = size;
    if (sameSize(size, this.view) && sameSize(size, this.known) && this.asking === 0) {
      this.port.changed?.();
      return;
    }
    // The view first, so that what the program draws for the new size finds it.
    this.setView(size);
    this.epoch++;
    this.asking++;
    if (this.settleTimer) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    const done = (): void => {
      this.asking--;
      if (this.disposed || this.asking > 0) return;
      this.settleTimer = setTimeout(() => {
        this.settleTimer = null;
        this.reconcile();
      }, SETTLE_MS);
    };
    this.port.ask(size).then(done, done);
    this.port.changed?.();
  }

  /** Keeps the view to the known size, unless an own request is on its way or just answered. */
  private reconcile(): void {
    if (this.disposed || this.asking > 0 || this.settleTimer !== null) return;
    const known = this.known;
    if (known && !sameSize(known, this.view)) {
      // A view that had no size yet has drawn nothing: its first attach brings the screen.
      const drawn = this.view !== null;
      this.setView(known);
      if (drawn) {
        if (this.redrawTimer) clearTimeout(this.redrawTimer);
        this.redrawTimer = setTimeout(() => {
          this.redrawTimer = null;
          this.port.redraw();
        }, REDRAW_DEBOUNCE_MS);
      }
    }
    this.port.changed?.();
  }

  private setView(size: TerminalSize): void {
    if (sameSize(size, this.view)) return;
    this.view = size;
    this.port.resizeView(size);
  }
}
