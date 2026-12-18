// ViaTransport over the mock daemon: the mock serves requests with `via` from a second mock world (another
// computer of the account) and sends that world's events back with `via`, as the daemon does.
import { afterEach, describe, expect, it } from 'vitest';
import type { Event, WorkspaceInfo } from './generated/index.ts';
import { MockTransport } from './mock/mock-transport.ts';
import type { ConnectionState } from './transport.ts';
import { ViaTransport } from './via-transport.ts';

const SERVER = 'b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0';
const INFRA: WorkspaceInfo = { id: 'ws_TGludXhTZXJ2ZXJJbmZyYTE', name: 'infra', folder: '/srv/infra', owner: true, roster_version: 1, online: true };
const open: { close(): void }[] = [];

afterEach(() => {
  for (const t of open.splice(0)) t.close();
});

const tick = (ms = 0): Promise<void> => new Promise((r) => setTimeout(r, ms));

async function setup(options: { api1?: boolean; offline?: boolean } = {}) {
  const host = new MockTransport(options.api1 ? { api1: true } : {});
  const world = new MockTransport({ computer: { id: SERVER, name: 'ian-server', workspaces: [INFRA] } });
  host.addComputer({ machine_id: SERVER, name: 'ian-server', ...(options.offline ? { online: false } : {}) }, world);
  open.push(host);
  await tick();
  const via = new ViaTransport(host, SERVER, { backoffMs: [5, 10, 20], refusedMs: 40 });
  open.push(via);
  const states: ConnectionState[] = [];
  via.onConnection((s) => states.push(s));
  return { host, world, via, states };
}

function until(transport: ViaTransport, state: ConnectionState['state']): Promise<void> {
  if (transport.connection().state === state) return Promise.resolve();
  return new Promise((resolve) => {
    const off = transport.onConnection((s) => {
      if (s.state === state) {
        off();
        resolve();
      }
    });
  });
}

describe('ViaTransport', () => {
  it('says connected once that computer answered status as itself, and sends every request with via', async () => {
    const { host, via } = await setup();
    await until(via, 'connected');
    const status = await via.request('status', {});
    expect(status.machine_id).toBe(SERVER);
    expect(status.workspaces.map((w) => w.name)).toEqual(['infra']);
    expect(host.log.filter((l) => l.op === 'status').every((l) => l.via === SERVER)).toBe(true);
  });

  it('gives that computer’s events to its own listeners only, never to this computer’s', async () => {
    const { host, via } = await setup();
    await until(via, 'connected');
    const here: Event[] = [];
    const there: Event[] = [];
    host.onEvent((e) => here.push(e));
    via.onEvent((e) => there.push(e));
    await host.subscribe(['sessions']);
    await via.subscribe(['sessions'], INFRA.id);
    const { session } = await via.request('session.start', { workspace: INFRA.id, kind: 'shell' });
    await tick();
    expect(session.machine).toBe(SERVER);
    expect(there.some((e) => e.event === 'sessions' && e.data.machine === SERVER)).toBe(true);
    expect(here.some((e) => e.event === 'sessions' && e.data.machine === SERVER)).toBe(false);
  });

  it('on the via event: disconnected with the reason, then status again, the subscriptions again, then connected', async () => {
    const { host, world, via, states } = await setup();
    await via.subscribe(['sessions', 'roster'], INFRA.id);
    await until(via, 'connected');
    host.log.splice(0);
    host.endLink(SERVER, 'ian-server went offline');
    await until(via, 'disconnected');
    expect(via.connection()).toMatchObject({ state: 'disconnected', message: 'ian-server went offline', retry_in_ms: 5 });
    // The other computer forgot this app's subscriptions with the link.
    await expect(via.request('status', {})).rejects.toMatchObject({ code: 'unavailable', message: 'ian-server went offline' });
    await until(via, 'connected');
    const ops = host.log.map((l) => `${l.op}:${l.via ?? ''}`);
    expect(ops.slice(0, 2)).toEqual([`status:${SERVER}`, `subscribe:${SERVER}`]);
    expect(states.map((s) => s.state).slice(-2)).toEqual(['disconnected', 'connected']);
    // The subscription is back on the new link: the world's events come through.
    const there: Event[] = [];
    via.onEvent((e) => there.push(e));
    await world.request('session.start', { kind: 'shell' });
    await tick();
    expect(there.some((e) => e.event === 'sessions')).toBe(true);
  });

  it('tries again with backoff while the computer is offline, and slowly while it refuses this one', async () => {
    const { host, via } = await setup({ offline: true });
    await until(via, 'disconnected');
    expect(via.connection()).toMatchObject({ message: 'ian-server is not online now', retry_in_ms: 5 });
    await tick(8);
    expect(via.connection()).toMatchObject({ retry_in_ms: 10 });
    host.setComputer(SERVER, { online: true, lets_you: 'waiting' });
    await tick(25);
    expect(via.connection()).toMatchObject({ state: 'disconnected', retry_in_ms: 40 });
    expect((via.connection() as { message?: string }).message).toContain('smurg computers allow ian-laptop');
    host.setComputer(SERVER, { lets_you: 'allowed' });
    await until(via, 'connected');
  });

  it('never says connected when another computer answers (an older local daemon ignores via)', async () => {
    const { via, host } = await setup({ api1: true });
    await until(via, 'disconnected');
    expect((via.connection() as { message?: string }).message).toContain('another computer answered (ian-laptop)');
    expect(host.log.some((l) => l.via !== undefined)).toBe(false);
    await expect(via.request('session.list', {})).rejects.toMatchObject({ code: 'unavailable' });
  });

  it('opens a new link after this computer’s daemon reconnected', async () => {
    const { host, via } = await setup();
    await until(via, 'connected');
    host.simulateRestart(5);
    await until(via, 'disconnected');
    await until(via, 'connected');
    expect((await via.request('status', {})).machine_id).toBe(SERVER);
  });

  it('close stops it and tells the local daemon to leave that computer', async () => {
    const { host, via } = await setup();
    await until(via, 'connected');
    via.close();
    await tick();
    expect(host.log.at(-1)).toMatchObject({ op: 'computer.leave', params: { machine: SERVER } });
    expect(host.log.at(-1)?.via).toBeUndefined();
    await expect(via.request('status', {})).rejects.toMatchObject({ code: 'unavailable' });
  });
});
