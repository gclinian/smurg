import { describe, expect, it } from 'vitest';
import { toBase64, utf8 } from '../api/base64.ts';
import type { AttachView, SessionAttachResult, SessionInfo } from '../api/generated/index.ts';
import { TerminalFeed, type FeedSink } from './terminal-feed.ts';

const SESSION: SessionInfo = { id: 's_1', name: 'api', machine: 'm', kind: 'claude', status: 'idle', folder: 'f', created_at: 0, cols: 80, rows: 24 };
const dec = new TextDecoder();

function harness() {
  const painted: string[] = [];
  const sink: FeedSink = {
    snapshot: (data, cols, rows) => painted.push(`[snap ${cols}x${rows}]${dec.decode(data)}`),
    write: (data) => painted.push(dec.decode(data)),
  };
  const attaches: (number | null)[] = [];
  const answers: ((view: AttachView) => void)[] = [];
  let detaches = 0;
  const feed = new TerminalFeed(sink, {
    attach: (have) => {
      attaches.push(have);
      return new Promise<SessionAttachResult>((resolve) => answers.push((data) => resolve({ session: SESSION, data })));
    },
    detach: () => detaches++,
  });
  const answer = async (view: AttachView): Promise<void> => {
    const next = answers.shift();
    if (!next) throw new Error('no attach is waiting');
    next(view);
    await new Promise((r) => setTimeout(r, 0));
  };
  const out = (offset: number, text: string) => feed.output({ offset, data: utf8(text) });
  return { feed, painted, attaches, answer, out, detaches: () => detaches, screen: () => painted.join('') };
}

const snapshot = (text: string, next: number): AttachView => ({ kind: 'snapshot', screen: toBase64(utf8(text)), next_offset: next, cols: 80, rows: 24 });
const tail = (from: number, text: string): AttachView => ({ kind: 'tail', from_offset: from, data: toBase64(utf8(text)) });

describe('TerminalFeed', () => {
  it('paints the snapshot, then output in order; drops duplicates; trims overlaps', async () => {
    const h = harness();
    const attaching = h.feed.attach();
    await h.answer(snapshot('hello', 5));
    await attaching;
    expect(h.feed.phase).toBe('live');
    h.out(5, ' wor');
    h.out(5, ' wor'); // duplicate
    h.out(7, 'orld'); // overlaps "or"
    h.out(0, 'hello'); // old
    expect(h.screen()).toBe('[snap 80x24]hello world');
    expect(h.feed.offset).toBe(11);
  });

  it('buffers output that arrives while the attach is on its way and places it by offset', async () => {
    const h = harness();
    const attaching = h.feed.attach();
    h.out(3, 'def'); // before the answer, partly covered by the snapshot
    h.out(6, 'ghi');
    await h.answer(snapshot('abcde', 5));
    await attaching;
    expect(h.screen()).toBe('[snap 80x24]abcdefghi');
  });

  it('attaches again from the rendered offset when bytes are missing, and fills the gap from the tail', async () => {
    const h = harness();
    const first = h.feed.attach();
    await h.answer(snapshot('ab', 2));
    await first;
    h.out(5, 'XYZ'); // bytes 2..5 never arrived
    expect(h.attaches).toEqual([null, 2]);
    expect(h.feed.phase).toBe('attaching');
    h.out(8, '!'); // while re-attaching: buffered
    await h.answer(tail(2, 'cdeXYZ'));
    expect(h.screen()).toBe('[snap 80x24]abcdeXYZ!');
    expect(h.feed.offset).toBe(9);
    expect(h.feed.resyncCount).toBe(1);
  });

  it('trims a tail that starts before what is rendered', async () => {
    const h = harness();
    const first = h.feed.attach();
    await h.answer(snapshot('abc', 3));
    await first;
    h.feed.connectionLost();
    const again = h.feed.attach();
    expect(h.attaches).toEqual([null, 3]);
    await h.answer(tail(1, 'bcdef'));
    await again;
    expect(h.screen()).toBe('[snap 80x24]abcdef');
  });

  it('falls back to a snapshot when a tail cannot continue the screen', async () => {
    const h = harness();
    const first = h.feed.attach();
    await h.answer(snapshot('abc', 3));
    await first;
    h.feed.connectionLost();
    void h.feed.attach();
    await h.answer(tail(10, 'later')); // starts beyond what is rendered: cannot be placed
    expect(h.attaches).toEqual([null, 3, null]);
    await h.answer(snapshot('fresh', 15));
    expect(h.painted.at(-1)).toBe('[snap 80x24]fresh');
    expect(h.feed.offset).toBe(15);
  });

  it('ignores output while detached, detaches once, keeps the offset for a tail later', async () => {
    const h = harness();
    const first = h.feed.attach();
    await h.answer(snapshot('abc', 3));
    await first;
    h.feed.detach();
    h.feed.detach();
    expect(h.detaches()).toBe(1);
    h.out(3, 'zzz');
    expect(h.screen()).toBe('[snap 80x24]abc');
    void h.feed.attach();
    expect(h.attaches.at(-1)).toBe(3);
  });

  it('a superseded attach does not paint', async () => {
    const h = harness();
    void h.feed.attach();
    h.feed.detach();
    await h.answer(snapshot('stale', 5));
    expect(h.painted).toEqual([]);
    expect(h.feed.phase).toBe('detached');
  });

  it('reports a failed attach and goes back to detached', async () => {
    const errors: unknown[] = [];
    const feed = new TerminalFeed({ snapshot: () => {}, write: () => {} }, { attach: () => Promise.reject(new Error('forbidden')), detach: () => {} }, { onError: (e) => errors.push(e) });
    await expect(feed.attach()).rejects.toThrow('forbidden');
    expect(feed.phase).toBe('detached');
    expect(errors).toHaveLength(1);
  });
});
