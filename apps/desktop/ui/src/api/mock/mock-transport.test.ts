import { describe, expect, it } from 'vitest';
import * as Y from 'yjs';
import { base64ToText, fromBase64, textToBase64, toBase64 } from '../base64.ts';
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
    await expect(mock.request('stop', {})).rejects.toMatchObject({ code: 'unknown_op' });
  });

  it('keeps a real Yjs document per open file, writable only with the editor role', async () => {
    const mock = await connected();
    const here = await mock.request('doc.open', { file: { path: 'README.md' } });
    expect(here.writable).toBe(true);
    const doc = new Y.Doc();
    Y.applyUpdate(doc, fromBase64(here.state));
    expect(doc.getText('content').toString()).toBe(mock.files['README.md']);
    const ravi = await mock.request('doc.open', { machine: M.ravi, file: { path: 'README.md' } });
    expect(ravi.writable).toBe(false);
    doc.getText('content').insert(0, 'x');
    await expect(mock.request('doc.update', { machine: M.ravi, file: { path: 'README.md' }, update: toBase64(Y.encodeStateAsUpdate(doc)) })).rejects.toMatchObject({ code: 'forbidden' });
    await expect(mock.request('doc.open', { file: { path: 'assets/logo.png' } })).rejects.toMatchObject({ code: 'bad_request' });
    mock.setMachineOnline(M.ravi, false);
    await expect(mock.request('doc.open', { machine: M.ravi, file: { path: 'README.md' } })).rejects.toMatchObject({ code: 'unavailable' });
  });

  it('lets a simulated teammate with the editor role type, and refuses one with the viewer role', async () => {
    const mock = await connected();
    await mock.subscribe(['doc']);
    const updates: string[] = [];
    mock.onEvent((e) => {
      if (e.event === 'doc') updates.push(e.data.kind);
    });
    await mock.request('doc.open', { file: { path: 'src/currency.ts' } });
    const mei = mock.addTeammate(M.ianLaptop, 'src/currency.ts', { id: 'u_mei', name: 'Mei', writable: true, line: 'hi' });
    const ravi = mock.addTeammate(M.ianLaptop, 'src/currency.ts', { id: 'u_ravi', name: 'Ravi', writable: false });
    for (let i = 0; i < 10; i++) mock.stepTeammates();
    await new Promise((r) => setTimeout(r, 0));
    const host = mock.docs.get(`${M.ianLaptop}|src/currency.ts`)!.host;
    expect(host.text()).toContain('\nhi');
    expect(updates).toContain('update');
    expect(updates).toContain('awareness');
    ravi.doc.getText('content').insert(0, 'RAVI');
    expect(host.text()).not.toContain('RAVI');
    mei.leave();
    ravi.leave();
    mock.close();
  });

  it('creates, renames and deletes files with the editor role only', async () => {
    const mock = await connected();
    await mock.request('files.create', { file: { path: 'src/money.ts' } });
    await mock.request('files.create', { file: { path: 'src/util' }, dir: true });
    let list = await mock.request('files.list', { dir: { path: 'src' } });
    expect(list.entries.map((e) => e.path)).toEqual(expect.arrayContaining(['src/money.ts', 'src/util']));
    await mock.request('files.rename', { from: { path: 'src/money.ts' }, to: 'src/util/money.ts' });
    list = await mock.request('files.list', { dir: { path: 'src/util' } });
    expect(list.entries.map((e) => e.path)).toEqual(['src/util/money.ts']);
    await mock.request('files.delete', { file: { path: 'src/util' } });
    list = await mock.request('files.list', { dir: { path: 'src' } });
    expect(list.entries.map((e) => e.path)).not.toContain('src/util');
    await expect(mock.request('files.create', { machine: M.ravi, file: { path: 'x.ts' } })).rejects.toMatchObject({ code: 'forbidden' });
    await expect(mock.request('files.create', { file: { path: '../x.ts' } })).rejects.toMatchObject({ code: 'bad_request' });
  });
});
