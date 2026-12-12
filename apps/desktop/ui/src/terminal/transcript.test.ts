// A registered session's conversation as the pane keeps it: appending after the cursor, starting over on `reset`, the
// cap, the prompts from the app placed by time, the send key, and the follower's timing.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppPrompt, SessionTranscriptResult, TranscriptCursor, TranscriptItem } from '../api/generated/index.ts';
import { TranscriptFollower, applyAnswer, emptyTranscript, feedRows, isSendKey, utf8Bytes, type TranscriptState } from './transcript.ts';

const say = (text: string, time?: string): TranscriptItem => ({ kind: 'assistant', text, ...(time ? { time } : {}) });
const at = (conversation: string, offset: number): TranscriptCursor => ({ conversation, offset });
const texts = (state: TranscriptState): string[] => state.entries.map((e) => e.item.text);

describe('the state of the conversation', () => {
  it('starts with the end of the conversation and appends what came after the cursor', () => {
    let s = applyAnswer(emptyTranscript, { prompts: [], items: [say('a'), say('b')], cursor: at('c1', 20), reset: true, earlier: true, listens: true }, null);
    expect(texts(s)).toEqual(['a', 'b']);
    expect(s).toMatchObject({ cursor: at('c1', 20), earlier: true, loaded: true, listens: true });
    const keys = s.entries.map((e) => e.key);
    s = applyAnswer(s, { prompts: [], items: [say('c')], cursor: at('c1', 30) }, at('c1', 20));
    expect(texts(s)).toEqual(['a', 'b', 'c']);
    // The shown items keep their keys; `earlier` stays; `listens` is what the last answer said.
    expect(s.entries.slice(0, 2).map((e) => e.key)).toEqual(keys);
    expect(s).toMatchObject({ cursor: at('c1', 30), earlier: true, listens: false });
  });

  it('drops what it shows on reset (another conversation, a shorter file)', () => {
    let s = applyAnswer(emptyTranscript, { prompts: [], items: [say('old')], cursor: at('c1', 10), reset: true }, null);
    s = applyAnswer(s, { prompts: [], items: [say('new')], cursor: at('c2', 5), reset: true }, at('c1', 10));
    expect(texts(s)).toEqual(['new']);
    expect(s.cursor).toEqual(at('c2', 5));
    expect(s.earlier).toBe(false);
  });

  it('keeps no cursor while smurg does not know the conversation file', () => {
    const s = applyAnswer(emptyTranscript, { items: [], prompts: [] }, null);
    expect(s.cursor).toBeNull();
    expect(s.loaded).toBe(true);
  });

  it('keeps at most the cap, dropping the oldest, and then says that earlier parts are not shown', () => {
    let s = applyAnswer(emptyTranscript, { prompts: [], items: [say('1'), say('2'), say('3')], cursor: at('c', 3), reset: true }, null, { keep: 4 });
    expect(s.earlier).toBe(false);
    s = applyAnswer(s, { prompts: [], items: [say('4'), say('5'), say('6')], cursor: at('c', 6) }, at('c', 3), { keep: 4 });
    expect(texts(s)).toEqual(['3', '4', '5', '6']);
    expect(s.earlier).toBe(true);
  });

  it('takes the prompts of every answer, unless the app changed them after the request went out', () => {
    const p: AppPrompt = { id: 1, text: 'x', at_ms: 1 };
    let s = applyAnswer(emptyTranscript, { items: [], cursor: at('c', 0), prompts: [p] }, null);
    expect(s.prompts).toEqual([p]);
    s = applyAnswer(s, { items: [], cursor: at('c', 0), prompts: [] }, at('c', 0), { keepPrompts: true });
    expect(s.prompts).toEqual([p]);
    s = applyAnswer(s, { prompts: [], items: [], cursor: at('c', 0) }, at('c', 0));
    expect(s.prompts).toEqual([]);
  });
});

describe('the feed', () => {
  const t0 = Date.parse('2026-12-12T10:00:00Z');
  const iso = (s: number): string => new Date(t0 + s * 1000).toISOString();

  it('places each prompt from the app where it was handed over; items without a time keep their order', () => {
    const s = applyAnswer(emptyTranscript, { prompts: [], items: [say('a', iso(0)), say('b'), say('c', iso(10)), say('d', iso(20))], cursor: at('c', 4), reset: true }, null);
    const prompts: AppPrompt[] = [
      { id: 3, text: 'late', at_ms: t0 + 12_000, delivered_ms: t0 + 30_000 },
      { id: 2, text: 'waits', at_ms: t0 + 1000 },
      // Written while it worked (before c), handed over when that turn ended (after c): it stands after c.
      { id: 1, text: 'between', at_ms: t0 + 5000, delivered_ms: t0 + 15_000 },
    ];
    const rows = feedRows(s.entries, prompts).map((r) => (r.type === 'item' ? r.entry.item.text : `[${r.prompt.text}]`));
    expect(rows).toEqual(['a', 'b', 'c', '[between]', 'd', '[late]', '[waits]']);
  });

  it('puts a prompt handed over before every shown item first', () => {
    const s = applyAnswer(emptyTranscript, { prompts: [], items: [say('a', iso(10))], cursor: at('c', 1), reset: true }, null);
    const rows = feedRows(s.entries, [{ id: 1, text: 'p', at_ms: t0, delivered_ms: t0 + 1 }]).map((r) => r.type);
    expect(rows).toEqual(['prompt', 'item']);
  });
});

describe('the prompt field', () => {
  const key = (over: Partial<KeyboardEvent>) => ({ key: 'Enter', shiftKey: false, altKey: false, ctrlKey: false, metaKey: false, isComposing: false, keyCode: 13, ...over });

  it('sends on Enter, not on Shift+Enter, and never while an input method composes', () => {
    expect(isSendKey(key({}))).toBe(true);
    expect(isSendKey(key({ shiftKey: true }))).toBe(false);
    expect(isSendKey(key({ isComposing: true }))).toBe(false);
    expect(isSendKey(key({ keyCode: 229 }))).toBe(false);
    expect(isSendKey(key({ key: 'a' }))).toBe(false);
  });

  it('counts bytes of UTF-8', () => {
    expect(utf8Bytes('abc')).toBe(3);
    expect(utf8Bytes('測試')).toBe(6);
    expect(utf8Bytes('é')).toBe(2);
  });
});

describe('the follower', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  /** A follower whose requests the test answers by hand. */
  function follower() {
    vi.useFakeTimers();
    const asked: (TranscriptCursor | null)[] = [];
    const pending: { resolve: (r: SessionTranscriptResult) => void; reject: (e: unknown) => void }[] = [];
    const states: TranscriptState[] = [];
    const problems: (string | null)[] = [];
    const f = new TranscriptFollower(
      {
        ask: (after) => {
          asked.push(after);
          return new Promise((resolve, reject) => pending.push({ resolve, reject }));
        },
        onState: (s) => states.push(s),
        onProblem: (p) => problems.push(p),
        describe: (e) => String((e as Error).message),
      },
      { everyMs: 1500, hiddenMs: 15_000, backoffMs: [3000, 6000] },
    );
    const answer = async (r: SessionTranscriptResult): Promise<void> => {
      pending.shift()?.resolve(r);
      await vi.advanceTimersByTimeAsync(0);
    };
    const fail = async (message: string): Promise<void> => {
      pending.shift()?.reject(new Error(message));
      await vi.advanceTimersByTimeAsync(0);
    };
    return { f, asked, pending, states, problems, answer, fail };
  }

  it('asks with the cursor of the last answer every 1.5 s, and at once again while there is more', async () => {
    const { f, asked, answer } = follower();
    f.start();
    expect(asked).toEqual([null]);
    await answer({ prompts: [], items: [say('a')], cursor: at('c', 1), reset: true, more: true });
    expect(asked).toEqual([null, at('c', 1)]);
    await answer({ prompts: [], items: [say('b')], cursor: at('c', 2) });
    expect(asked).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1499);
    expect(asked).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toEqual([null, at('c', 1), at('c', 2)]);
    expect(texts(f.current)).toEqual(['a', 'b']);
    f.dispose();
  });

  it('never has two requests out; a poke meanwhile asks right after the answer', async () => {
    const { f, asked, answer } = follower();
    f.start();
    f.poke();
    f.poke();
    expect(asked).toHaveLength(1);
    await answer({ prompts: [], items: [], cursor: at('c', 0), reset: true });
    expect(asked).toHaveLength(2);
    f.dispose();
  });

  it('says a failure once per attempt and tries again later and later; a success clears it', async () => {
    const { f, asked, problems, fail, answer } = follower();
    f.start();
    await fail('the daemon is busy');
    expect(problems).toEqual(['the daemon is busy']);
    await vi.advanceTimersByTimeAsync(2999);
    expect(asked).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(2);
    await fail('the daemon is busy');
    await vi.advanceTimersByTimeAsync(5999);
    expect(asked).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(3);
    await answer({ prompts: [], items: [], cursor: at('c', 0), reset: true });
    expect(problems.at(-1)).toBeNull();
    f.dispose();
  });

  it('asks seldom while hidden and not at all while disconnected; catches up at once when back', async () => {
    const { f, asked, answer } = follower();
    f.start();
    await answer({ prompts: [], items: [], cursor: at('c', 0), reset: true });
    f.setActive(false, true);
    await vi.advanceTimersByTimeAsync(1500);
    expect(asked).toHaveLength(1);
    f.setActive(true, true);
    expect(asked).toHaveLength(2);
    await answer({ prompts: [], items: [], cursor: at('c', 0) });
    f.setActive(true, false);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(asked).toHaveLength(2);
    f.setActive(true, true);
    expect(asked).toHaveLength(3);
    f.dispose();
  });

  it('reads an ended session once more and then no more, also when that read fails', async () => {
    const { f, asked, answer, states } = follower();
    f.start();
    await answer({ prompts: [], items: [say('a')], cursor: at('c', 1), reset: true });
    f.finish();
    expect(asked).toHaveLength(2);
    await answer({ prompts: [], items: [say('its last words')], cursor: at('c', 2) });
    expect(states.at(-1)?.entries.map((e) => e.item.text)).toEqual(['a', 'its last words']);
    await vi.advanceTimersByTimeAsync(120_000);
    f.setActive(true, true);
    await vi.advanceTimersByTimeAsync(120_000);
    expect(asked).toHaveLength(2);
    f.dispose();
  });

  it('applies no answer after it was disposed', async () => {
    const { f, states, answer, asked } = follower();
    f.start();
    f.dispose();
    await answer({ prompts: [], items: [say('late')], cursor: at('c', 1), reset: true });
    expect(states).toEqual([]);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(asked).toHaveLength(1);
  });

  it('keeps the prompts the app set while a request was out', async () => {
    const { f, answer } = follower();
    f.start();
    const mine: AppPrompt = { id: 1, text: 'mine', at_ms: 5 };
    f.setPrompts([mine]);
    await answer({ items: [], cursor: at('c', 0), reset: true, prompts: [] });
    expect(f.current.prompts).toEqual([mine]);
    f.dispose();
  });
});
