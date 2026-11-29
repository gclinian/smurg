import { describe, expect, it } from 'vitest';
import { base64ToText, textToBase64 } from '../base64.ts';
import { TransportError } from '../transport.ts';
import { M } from './fixtures.ts';
import { MockTransport } from './mock-transport.ts';

const connected = async () => {
  const mock = new MockTransport();
  await new Promise((r) => setTimeout(r, 0));
  return mock;
};

describe('the mock daemon applies the rules the screens depend on', () => {
  it('types only with the agent role and resizes only here', async () => {
    const mock = await connected();
    await expect(mock.request('session.input', { machine: M.ravi, session: 's_3c00000000000001', data: textToBase64('x') })).rejects.toMatchObject({ code: 'forbidden' });
    await expect(mock.request('session.resize', { session: 's_2b00000000000001', cols: 80, rows: 24 })).rejects.toBeInstanceOf(TransportError);
    await mock.request('session.input', { machine: M.mei, session: 's_2b00000000000001', data: textToBase64('x') });
  });

  it('attaches with a snapshot, then a tail from a known offset, and streams output to subscribers', async () => {
    const mock = await connected();
    await mock.subscribe(['output']);
    const first = await mock.request('session.attach', { session: 's_1a00000000000003' });
    expect(first.data.kind).toBe('snapshot');
    const next = first.data.kind === 'snapshot' ? first.data.next_offset : -1;
    const events: { offset: number; text: string }[] = [];
    mock.onEvent((e) => {
      if (e.event === 'output') events.push({ offset: e.data.offset, text: base64ToText(e.data.data) });
    });
    await mock.request('session.input', { session: 's_1a00000000000003', data: textToBase64('ls\r') });
    await new Promise((r) => setTimeout(r, 0));
    expect(events[0]?.offset).toBe(next);
    expect(events.map((e) => e.text).join('')).toContain('README.md');
    const again = await mock.request('session.attach', { session: 's_1a00000000000003', have_offset: next });
    expect(again.data.kind).toBe('tail');
    if (again.data.kind === 'tail') expect(again.data.from_offset).toBe(next);
  });

  it('“always allow” delivers the mail and sets the sender’s mail policy to allow', async () => {
    const mock = await connected();
    const held = mock.inbox.find((i) => i.item.kind === 'held_mail')!;
    await mock.request('inbox.answer', { item: held.id, answer: 'always' });
    expect(mock.roster.find((m) => m.user_id === 'u_ravi')?.grant?.mail).toBe('allow');
    expect(mock.mail.find((m) => m.mail.id === 'm_0000000000000003')?.held).toBe(false);
    await expect(mock.request('inbox.answer', { item: held.id, answer: 'always' })).rejects.toMatchObject({ code: 'not_found' });
  });

  it('refuses unknown ops like the daemon would', async () => {
    const mock = await connected();
    await expect(mock.request('doc.open', { file: { path: 'README.md' } })).rejects.toMatchObject({ code: 'unknown_op' });
  });
});
