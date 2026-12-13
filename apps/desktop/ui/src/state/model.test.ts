import { describe, expect, it } from 'vitest';
import { utf8, toBase64 } from '../api/base64.ts';
import { M, WORKSPACE } from '../api/mock/fixtures.ts';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { TransportError } from '../api/transport.ts';
import { APP_TOPICS, AppModel } from './model.ts';

const settle = () => new Promise((r) => setTimeout(r, 0));

async function loaded(mock = new MockTransport()) {
  const model = new AppModel(mock);
  model.start();
  await settle();
  while (model.load.get().state !== 'ready') {
    if (model.load.get().state === 'error') throw new Error(model.load.get().error);
    await settle();
  }
  return { model, mock };
}

describe('AppModel', () => {
  it('loads everything after connecting, subscribing before listing', async () => {
    const { model, mock } = await loaded();
    expect(model.status.get()?.machine_name).toBe('ian-laptop');
    expect(model.workspaceId.get()).toBe(WORKSPACE.id);
    expect(model.roster.get().members.map((m) => m.name)).toEqual(['Ian', 'Mei', 'Ravi', 'Sofia']);
    expect(model.inbox.get()).toHaveLength(10);
    expect(model.tasks.get().length).toBeGreaterThan(0);
    // This machine and the online machines of others; offline ones are not asked.
    expect(Object.keys(model.sessions.get()).sort()).toEqual([M.ianLaptop, M.mei, M.ravi].sort());
    const ops = mock.log.map((l) => l.op);
    expect(ops.indexOf('subscribe')).toBeLessThan(ops.indexOf('members'));
    expect(mock.log.find((l) => l.op === 'subscribe')?.params).toEqual({ workspace: WORKSPACE.id, topics: APP_TOPICS });
    // This machine's list is asked without `machine`, others with it.
    const lists = mock.log.filter((l) => l.op === 'session.list').map((l) => (l.params as { machine?: string }).machine ?? 'here');
    expect(lists.sort()).toEqual(['here', M.mei, M.ravi].sort());
  });

  it('follows events and ignores other workspaces and unknown events', async () => {
    const { model } = await loaded();
    model.handle({ event: 'sessions', data: { workspace: WORKSPACE.id, machine: M.mei, sessions: [] } });
    expect(model.sessions.get()[M.mei]).toEqual([]);
    model.handle({ event: 'inbox', data: { workspace: 'ws_other_other_other_other', items: [] } });
    expect(model.inbox.get()).toHaveLength(10);
    model.handle({ event: 'inbox', data: { workspace: WORKSPACE.id, items: [] } });
    expect(model.inbox.get()).toHaveLength(0);
    const task = { ...model.tasks.get()[0]!, state: 'done' as const };
    model.handle({ event: 'tasks', data: { workspace: WORKSPACE.id, task } });
    expect(model.tasks.get().find((t) => t.id === task.id)?.state).toBe('done');
    model.handle({ event: 'newer-than-this-build', data: { workspace: WORKSPACE.id } } as never);
  });

  it('routes output to the listeners of that session only, decoded', async () => {
    const { model } = await loaded();
    const got: string[] = [];
    const off = model.onOutput(M.mei, 's_2b00000000000001', (o) => got.push(`${o.offset}:${new TextDecoder().decode(o.data)}`));
    model.handle({ event: 'output', data: { workspace: WORKSPACE.id, machine: M.mei, session: 's_2b00000000000001', offset: 7, data: toBase64(utf8('hi')) } });
    model.handle({ event: 'output', data: { workspace: WORKSPACE.id, machine: M.ravi, session: 's_2b00000000000001', offset: 9, data: toBase64(utf8('no')) } });
    off();
    model.handle({ event: 'output', data: { workspace: WORKSPACE.id, machine: M.mei, session: 's_2b00000000000001', offset: 9, data: toBase64(utf8('late')) } });
    expect(got).toEqual(['7:hi']);
  });

  it('answers an inbox item at once and puts it back when the daemon refuses', async () => {
    const { model, mock } = await loaded();
    const item = model.inbox.get()[0]!;
    await model.answerInbox(item.id, 'allow');
    expect(model.inbox.get().some((i) => i.id === item.id)).toBe(false);
    expect(mock.log.at(-1)).toEqual({ op: 'inbox.answer', params: { workspace: WORKSPACE.id, item: item.id, answer: 'allow' } });
    const other = model.inbox.get()[0]!;
    mock.inbox = mock.inbox.filter((i) => i.id !== other.id); // the daemon no longer has it: not_found
    const error = await model.answerInbox(other.id, 'deny').catch((e: unknown) => e);
    expect((error as TransportError).code).toBe('not_found');
    expect(model.inbox.get().some((i) => i.id === other.id)).toBe(true);
  });

  it('records a machine whose sessions cannot be listed', async () => {
    const mock = new MockTransport();
    const { model } = await loaded(mock);
    mock.roster.find((m) => m.name === 'Mei')!.machines[0]!.online = false;
    await model.refreshSessions(M.mei);
    expect(model.sessionErrors.get()[M.mei]).toBe('unavailable');
  });

  it('reloads after a reconnect and tells the terminals', async () => {
    const { model, mock } = await loaded();
    let reconnects = 0;
    model.onReconnect(() => reconnects++);
    mock.simulateRestart(5);
    expect(model.connection.get().state).toBe('disconnected');
    await new Promise((r) => setTimeout(r, 30));
    expect(model.connection.get().state).toBe('connected');
    expect(reconnects).toBe(1);
    expect(mock.log.filter((l) => l.op === 'status')).toHaveLength(2);
  });

  it('sets a grant with only the changed fields and updates the roster', async () => {
    const { model, mock } = await loaded();
    await model.setGrant('u_ravi', { role: 'agent' });
    expect(mock.log.filter((l) => l.op === 'grant.set').at(-1)).toEqual({ op: 'grant.set', params: { workspace: WORKSPACE.id, member: 'u_ravi', role: 'agent' } });
    expect(model.roster.get().members.find((m) => m.user_id === 'u_ravi')?.grant).toEqual({ role: 'agent', mail: 'ask' });
  });

  it('a member without a grant of their own takes the other field from the default', async () => {
    const { model } = await loaded();
    const sofia = () => model.roster.get().members.find((m) => m.user_id === 'u_sofia');
    expect(sofia()).toMatchObject({ grant: { role: 'agent', mail: 'allow' }, grant_is_default: true });
    await model.setGrant('u_sofia', { role: 'editor' });
    expect(sofia()).toMatchObject({ grant: { role: 'editor', mail: 'allow' }, grant_is_default: false });
  });

  it('sets the machine’s default grant; members without their own follow it, and a roster event carries it', async () => {
    const { model, mock } = await loaded();
    // Out of the box every member without a grant of their own has the agent role here.
    expect(model.roster.get().defaultGrant).toEqual({ role: 'agent', mail: 'allow' });
    expect(model.roster.get().members.find((m) => m.user_id === 'u_sofia')?.grant).toEqual({ role: 'agent', mail: 'allow' });
    // One command closes it.
    await model.setDefaultGrant({ role: 'viewer', mail: 'ask' });
    expect(mock.log.filter((l) => l.op === 'grant.default').at(-1)).toEqual({ op: 'grant.default', params: { role: 'viewer', mail: 'ask' } });
    expect(model.roster.get().defaultGrant).toEqual({ role: 'viewer', mail: 'ask' });
    expect(model.roster.get().members.find((m) => m.user_id === 'u_sofia')?.grant).toEqual({ role: 'viewer', mail: 'ask' });
    // Ravi has a grant of his own: the default does not change it.
    expect(model.roster.get().members.find((m) => m.user_id === 'u_ravi')?.grant).toEqual({ role: 'viewer', mail: 'ask' });
    await model.setDefaultGrant({ role: 'agent' });
    expect(model.roster.get().defaultGrant).toEqual({ role: 'agent', mail: 'ask' });
    // Another window (or smurg grant --default) changes it: the roster event says so.
    await mock.request('grant.default', { role: 'editor', mail: 'allow' });
    await new Promise((r) => setTimeout(r, 0));
    expect(model.roster.get().defaultGrant).toEqual({ role: 'editor', mail: 'allow' });
  });
});
