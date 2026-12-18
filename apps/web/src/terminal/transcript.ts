// A registered session's conversation as the app shows it (TranscriptPane): what `session.transcript` answered so
// far, the prompts written from the app, and the follower that asks again and again. The state functions are pure;
// the follower only owns timers and one request at a time. Tested in transcript.test.ts.
import type { AppPrompt, SessionTranscriptResult, TranscriptCursor, TranscriptItem } from '../api/generated/index.ts';

/** The most items a pane keeps; older ones are dropped (and the "earlier parts" line shows). */
export const TRANSCRIPT_KEEP = 1000;

/** One item with a key that stays the same while it is shown (React's list key). */
export interface TranscriptEntry {
  readonly key: number;
  readonly item: TranscriptItem;
}

export interface TranscriptState {
  /** Oldest first. */
  readonly entries: readonly TranscriptEntry[];
  /** The next request's `after`; null: ask without (smurg does not know the conversation file yet, or no answer yet). */
  readonly cursor: TranscriptCursor | null;
  /** Earlier parts of the conversation are not shown (the daemon left them out, or the pane dropped them). */
  readonly earlier: boolean;
  /** An answer came. */
  readonly loaded: boolean;
  readonly prompts: readonly AppPrompt[];
  readonly listens: boolean;
  readonly nextKey: number;
}

export const emptyTranscript: TranscriptState = { entries: [], cursor: null, earlier: false, loaded: false, prompts: [], listens: false, nextKey: 1 };

/**
 * Applies one answer of `session.transcript` that was asked with `asked` as its `after`. `reset` (or a request
 * without `after`) replaces what is shown; otherwise the items are appended. Keeps at most `keep` items.
 * `keepPrompts`: the app changed the prompts after this request was sent, so the answer's are older than the shown.
 */
export function applyAnswer(
  state: TranscriptState,
  answer: SessionTranscriptResult,
  asked: TranscriptCursor | null,
  options: { keep?: number; keepPrompts?: boolean } = {},
): TranscriptState {
  const keep = options.keep ?? TRANSCRIPT_KEEP;
  const replace = answer.reset === true || asked === null;
  let nextKey = state.nextKey;
  const fresh = answer.items.map((item) => ({ key: nextKey++, item }));
  let entries = replace ? fresh : fresh.length === 0 ? state.entries : [...state.entries, ...fresh];
  let earlier = replace ? answer.earlier === true : state.earlier;
  if (entries.length > keep) {
    entries = entries.slice(entries.length - keep);
    earlier = true;
  }
  return {
    entries,
    cursor: answer.cursor ?? null,
    earlier,
    loaded: true,
    prompts: options.keepPrompts ? state.prompts : (answer.prompts ?? []),
    listens: answer.listens === true,
    nextKey,
  };
}

/** The prompts (and whether a hook of the agent waits) as `session.prompt` or `session.prompt.drop` answered them. */
export function withPrompts(state: TranscriptState, prompts: readonly AppPrompt[], listens: boolean = state.listens): TranscriptState {
  return { ...state, prompts, listens };
}

/** A prompt from the app that smurg has not handed over yet. */
export const promptWaits = (prompt: AppPrompt): boolean => prompt.delivered_ms === null || prompt.delivered_ms === undefined;

export type FeedRow = { readonly type: 'item'; readonly key: string; readonly entry: TranscriptEntry } | { readonly type: 'prompt'; readonly key: string; readonly prompt: AppPrompt };

/** Where a prompt from the app stands in the conversation: when the agent got it; one that waits comes last. */
const promptTime = (prompt: AppPrompt): number => prompt.delivered_ms ?? Number.POSITIVE_INFINITY;

/**
 * The feed, oldest first: the items in their order, and each prompt from the app that was handed over before the
 * first item with a later time (`delivered_ms` against the item's `time`: what the agent did because of it
 * follows it). Items without a time that can be read keep their place; prompts that wait, and prompts later than
 * every timed item, come last.
 */
export function feedRows(entries: readonly TranscriptEntry[], prompts: readonly AppPrompt[]): FeedRow[] {
  const queue = [...prompts].sort((a, b) => promptTime(a) - promptTime(b) || a.id - b.id);
  const rows: FeedRow[] = [];
  let next = 0;
  for (const entry of entries) {
    const at = entry.item.time ? Date.parse(entry.item.time) : NaN;
    if (Number.isFinite(at)) {
      while (next < queue.length && promptTime(queue[next] as AppPrompt) <= at) {
        const prompt = queue[next++] as AppPrompt;
        rows.push({ type: 'prompt', key: `p${prompt.id}`, prompt });
      }
    }
    rows.push({ type: 'item', key: `i${entry.key}`, entry });
  }
  for (; next < queue.length; next++) {
    const prompt = queue[next] as AppPrompt;
    rows.push({ type: 'prompt', key: `p${prompt.id}`, prompt });
  }
  return rows;
}

/** The size of a text in bytes of UTF-8 (what PROMPT_MAX_BYTES counts). */
export function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** The key that sends a prompt: Enter without Shift, and never while an input method composes (keyCode 229). */
export function isSendKey(event: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'isComposing' | 'keyCode' | 'altKey' | 'ctrlKey' | 'metaKey'>): boolean {
  if (event.key !== 'Enter' || event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return false;
  return !event.isComposing && event.keyCode !== 229;
}

// ---- the follower -------------------------------------------------------------------------------------------------

export interface FollowerTiming {
  /** Between two requests while the pane is shown. */
  readonly everyMs: number;
  /** Between two requests while the pane is hidden. */
  readonly hiddenMs: number;
  /** After failed requests, one after another (the last repeats). */
  readonly backoffMs: readonly number[];
}

export const FOLLOW_TIMING: FollowerTiming = { everyMs: 1500, hiddenMs: 15_000, backoffMs: [3000, 6000, 15_000, 30_000] };
/** A conversation on another computer: every request goes through the relay to it, so less often. */
export const REMOTE_FOLLOW_TIMING: FollowerTiming = { everyMs: 3000, hiddenMs: 60_000, backoffMs: [6000, 15_000, 30_000, 60_000] };

export interface FollowerHost {
  readonly ask: (after: TranscriptCursor | null) => Promise<SessionTranscriptResult>;
  readonly onState: (state: TranscriptState) => void;
  /** Why the last request failed (a message), or null when the last one worked. */
  readonly onProblem: (message: string | null) => void;
  readonly describe: (error: unknown) => string;
}

/**
 * Follows one session's conversation: one request at a time, at once again while the daemon says `more`, every
 * `everyMs` while shown, every `hiddenMs` while hidden, not at all while disconnected; after a failure with a growing
 * back-off. `poke` asks at once (after a prompt was sent or taken back, when the status changed, when shown again).
 * After `dispose` no answer is applied.
 */
export class TranscriptFollower {
  private state: TranscriptState = emptyTranscript;
  private busy = false;
  private again = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private failures = 0;
  private visible = true;
  private connected = true;
  /** The session ended: after the read that follows, no more. */
  private finished = false;
  /** Counts the times the app set the prompts itself (a request sent before the last one carries older prompts). */
  private promptEdits = 0;

  private readonly host: FollowerHost;
  private readonly timing: FollowerTiming;

  constructor(host: FollowerHost, timing: FollowerTiming = FOLLOW_TIMING) {
    this.host = host;
    this.timing = timing;
  }

  get current(): TranscriptState {
    return this.state;
  }

  start(): void {
    this.poke();
  }

  /** Shown or hidden, connected or not. Shown again or connected again: ask at once. */
  setActive(visible: boolean, connected: boolean): void {
    const woke = (visible && !this.visible) || (connected && !this.connected);
    this.visible = visible;
    this.connected = connected;
    if (!connected) {
      this.clearTimer();
      return;
    }
    if (woke) this.poke();
    else if (!this.busy && !this.disposed && !this.finished) this.schedule(this.failures > 0 ? this.backoff() : this.nextDelay());
  }

  /** The session ended: one more read (what it said last), then no more, also when that read fails. */
  finish(): void {
    if (this.disposed || this.finished) return;
    this.finished = true;
    this.poke();
  }

  /** Ask now (or right after the request in flight). */
  poke(): void {
    if (this.disposed || !this.connected) return;
    if (this.busy) {
      this.again = true;
      return;
    }
    this.clearTimer();
    void this.run();
  }

  setPrompts(prompts: readonly AppPrompt[], listens?: boolean): void {
    if (this.disposed) return;
    this.promptEdits++;
    this.state = withPrompts(this.state, prompts, listens ?? this.state.listens);
    this.host.onState(this.state);
  }

  dispose(): void {
    this.disposed = true;
    this.clearTimer();
  }

  private async run(): Promise<void> {
    this.busy = true;
    this.again = false;
    const asked = this.state.cursor;
    const edits = this.promptEdits;
    let more = false;
    let failed = false;
    try {
      const answer = await this.host.ask(asked);
      if (this.disposed) return;
      this.state = applyAnswer(this.state, answer, asked, { keepPrompts: edits !== this.promptEdits });
      this.failures = 0;
      more = answer.more === true;
      this.host.onState(this.state);
      this.host.onProblem(null);
    } catch (error) {
      if (this.disposed) return;
      failed = true;
      this.failures++;
      this.host.onProblem(this.host.describe(error));
    } finally {
      this.busy = false;
    }
    if (this.disposed || !this.connected) return;
    if (!failed && (more || this.again)) this.schedule(0);
    else if (!this.finished) this.schedule(failed ? this.backoff() : this.nextDelay());
  }

  private nextDelay(): number {
    return this.visible ? this.timing.everyMs : this.timing.hiddenMs;
  }

  private backoff(): number {
    const list = this.timing.backoffMs;
    return list[Math.min(this.failures - 1, list.length - 1)] ?? this.timing.everyMs;
  }

  private schedule(ms: number): void {
    this.clearTimer();
    if (this.disposed || !this.connected) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.run();
    }, ms);
  }

  private clearTimer(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }
}
