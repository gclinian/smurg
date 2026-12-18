// The byte-exact feed of one terminal view (DESIGN.md section 7 "Output"; the idea comes from the legacy web app's
// terminal-feed.ts). `session.attach` answers with a snapshot (the screen plus the next offset) or, when the offset
// we already have is still in the daemon's raw tail, the bytes since then; `output` events follow, each addressed
// by the absolute offset of its first byte. So every chunk is placed exactly:
//  - a chunk that ends at or before what is rendered is a duplicate and dropped;
//  - an overlapping chunk is trimmed;
//  - a chunk that starts beyond what is rendered means bytes are missing: the feed attaches again with
//    `have_offset` = what is rendered (the daemon answers the missing tail, or a snapshot when it is gone).
// Output that arrives while an attach is on its way is buffered and placed after the answer, by offset: events and
// the attach answer may come over different channels (the Tauri shell emits events apart from command results),
// so their order is never relied upon.
import type { AttachView, SessionAttachResult } from '../api/generated/index.ts';
import { fromBase64 } from '../api/base64.ts';

export interface FeedSink {
  /** Reset, set the size, paint the serialized screen. */
  snapshot(data: Uint8Array, cols: number, rows: number): void;
  write(data: Uint8Array): void;
}

export interface FeedPort {
  /** `session.attach` with this `have_offset` (null: a snapshot). */
  attach(haveOffset: number | null): Promise<SessionAttachResult>;
  /** `session.detach` (fire and forget). */
  detach(): void;
}

export interface FeedHooks {
  onAttached?(result: SessionAttachResult): void;
  onError?(error: unknown): void;
}

export type FeedPhase = 'detached' | 'attaching' | 'live';

export interface FeedOutput {
  readonly offset: number;
  readonly data: Uint8Array;
}

/** Output buffered during an attach beyond this is dropped and the feed attaches again from its offset. */
export const FEED_BUFFER_MAX_BYTES = 8 * 1024 * 1024;
/** More resyncs than this within RESYNC_WINDOW_MS fall back to a snapshot (something keeps losing bytes). */
const RESYNC_BURST = 5;
const RESYNC_WINDOW_MS = 2000;

export class TerminalFeed {
  private readonly sink: FeedSink;
  private readonly port: FeedPort;
  private readonly hooks: FeedHooks;
  private phaseValue: FeedPhase = 'detached';
  /** Next byte offset to render; everything before it is on screen. Null until the first attach. */
  private offsetValue: number | null = null;
  private attempt = 0;
  private buffered: FeedOutput[] = [];
  private bufferedBytes = 0;
  private overflow = false;
  private resyncs = 0;
  private recentResyncs: number[] = [];
  private readonly now: () => number;

  constructor(sink: FeedSink, port: FeedPort, hooks: FeedHooks = {}, now: () => number = () => Date.now()) {
    this.sink = sink;
    this.port = port;
    this.hooks = hooks;
    this.now = now;
  }

  get phase(): FeedPhase {
    return this.phaseValue;
  }

  get offset(): number | null {
    return this.offsetValue;
  }

  get resyncCount(): number {
    return this.resyncs;
  }

  /** Attaches (again) from what is rendered. Resolves when live or superseded; rejects when the request fails. */
  async attach(): Promise<void> {
    const token = ++this.attempt;
    this.clearBuffer();
    this.phaseValue = 'attaching';
    const haveOffset = this.offsetValue;
    let result: SessionAttachResult;
    try {
      result = await this.port.attach(haveOffset);
    } catch (error) {
      if (token !== this.attempt) return;
      this.phaseValue = 'detached';
      this.clearBuffer();
      this.hooks.onError?.(error);
      throw error;
    }
    if (token !== this.attempt) return;
    this.hooks.onAttached?.(result);
    if (!this.apply(result.data, haveOffset)) {
      // A tail that cannot be placed: start over from a snapshot.
      this.offsetValue = null;
      return this.resync();
    }
    this.phaseValue = 'live';
    const pending = this.buffered;
    const overflowed = this.overflow;
    this.clearBuffer();
    if (overflowed) return this.resync();
    for (const item of pending) {
      if (this.phaseValue !== 'live' || token !== this.attempt) return;
      this.place(item);
    }
  }

  /** Applies an attach answer; false when a tail does not continue what is rendered. */
  private apply(view: AttachView, haveOffset: number | null): boolean {
    if (view.kind === 'snapshot') {
      this.sink.snapshot(fromBase64(view.screen), view.cols, view.rows);
      this.offsetValue = view.next_offset;
      return true;
    }
    const data = fromBase64(view.data);
    if (haveOffset === null || view.from_offset > haveOffset) return false;
    const end = view.from_offset + data.length;
    if (end > haveOffset) this.sink.write(data.subarray(haveOffset - view.from_offset));
    this.offsetValue = Math.max(end, haveOffset);
    return true;
  }

  /** Stops receiving (the pane closed or hid): `session.detach`; the offset is kept for a later tail. */
  detach(): void {
    this.attempt++;
    const was = this.phaseValue;
    this.phaseValue = 'detached';
    this.clearBuffer();
    if (was !== 'detached') this.port.detach();
  }

  /** The connection dropped: the daemon forgot this attachment. The offset is kept. */
  connectionLost(): void {
    this.attempt++;
    this.phaseValue = 'detached';
    this.clearBuffer();
  }

  /** The view was recreated: the next attach gets a snapshot. */
  forgetOffset(): void {
    this.offsetValue = null;
  }

  output(event: FeedOutput): void {
    switch (this.phaseValue) {
      case 'attaching':
        if (this.overflow) return;
        this.bufferedBytes += event.data.length;
        if (this.bufferedBytes > FEED_BUFFER_MAX_BYTES) {
          this.buffered = [];
          this.overflow = true;
          return;
        }
        this.buffered.push(event);
        return;
      case 'live':
        this.place(event);
        return;
      default:
        return;
    }
  }

  private place(event: FeedOutput): void {
    const expected = this.offsetValue;
    if (expected === null) return;
    const end = event.offset + event.data.length;
    if (end <= expected) return;
    if (event.offset > expected) {
      void this.resync();
      return;
    }
    this.sink.write(event.offset < expected ? event.data.subarray(expected - event.offset) : event.data);
    this.offsetValue = end;
  }

  private resync(): Promise<void> {
    this.resyncs++;
    const now = this.now();
    this.recentResyncs = [...this.recentResyncs.filter((t) => now - t < RESYNC_WINDOW_MS), now];
    if (this.recentResyncs.length > RESYNC_BURST) {
      this.recentResyncs = [];
      this.offsetValue = null;
    }
    return this.attach().catch(() => {
      // reported through hooks.onError
    });
  }

  private clearBuffer(): void {
    this.buffered = [];
    this.bufferedBytes = 0;
    this.overflow = false;
  }
}
