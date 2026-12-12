// @vitest-environment node
// WsTransport against a real WebSocket server in the test (the `ws` package): the envelope must be exactly the
// daemon socket's, the token must be in the URL and in `auth`, events and responses must be told apart.
import type { AddressInfo } from 'node:net';
import { afterEach, describe, expect, it } from 'vitest';
import { WebSocket, WebSocketServer, type WebSocket as ServerSocket } from 'ws';
import type { ConnectionState } from './transport.ts';
import { TransportError } from './transport.ts';
import { WsTransport, bridgeUrl, type WebSocketLike } from './ws-transport.ts';

interface Server {
  wss: WebSocketServer;
  url: string;
  received: Record<string, unknown>[];
  urls: string[];
  sockets: ServerSocket[];
  /** What the fake daemon answers; returns the raw text frames to send back. */
  answer: (request: Record<string, unknown>) => string[];
}

const servers: Server[] = [];
const transports: WsTransport[] = [];

async function startServer(port = 0): Promise<Server> {
  const wss = new WebSocketServer({ host: '127.0.0.1', port });
  await new Promise<void>((resolve) => wss.once('listening', () => resolve()));
  const server: Server = {
    wss,
    url: `ws://127.0.0.1:${(wss.address() as AddressInfo).port}/`,
    received: [],
    urls: [],
    sockets: [],
    answer: (req) => [JSON.stringify({ id: req['id'], ok: true, result: {} })],
  };
  wss.on('connection', (socket, request) => {
    server.urls.push(request.url ?? '');
    server.sockets.push(socket);
    socket.on('message', (raw) => {
      const request = JSON.parse(String(raw)) as Record<string, unknown>;
      server.received.push(request);
      for (const frame of server.answer(request)) socket.send(frame);
    });
  });
  servers.push(server);
  return server;
}

function connect(server: Server, token = 'owner-secret'): WsTransport {
  const transport = new WsTransport({
    url: server.url,
    token,
    backoffMs: 20,
    maxBackoffMs: 40,
    createSocket: (url) => new WebSocket(url) as unknown as WebSocketLike,
  });
  transports.push(transport);
  return transport;
}

function until(transport: WsTransport, state: ConnectionState['state']): Promise<void> {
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

afterEach(async () => {
  for (const t of transports.splice(0)) t.close();
  for (const s of servers.splice(0)) await new Promise<void>((resolve) => s.wss.close(() => resolve()));
});

describe('WsTransport', () => {
  it('puts the owner token in the URL', () => {
    expect(bridgeUrl('ws://127.0.0.1:7777/', 'a b')).toBe('ws://127.0.0.1:7777/?token=a+b');
  });

  it('sends exactly {id, op, params, auth} and resolves with the result', async () => {
    const server = await startServer();
    server.answer = (req) => [JSON.stringify({ id: req['id'], ok: true, result: { machine: 'm1', sessions: [] } })];
    const transport = connect(server);
    await until(transport, 'connected');
    const result = await transport.request('session.list', { machine: 'm1' });
    expect(result).toEqual({ machine: 'm1', sessions: [] });
    expect(server.urls[0]).toBe('/?token=owner-secret');
    const sent = server.received[0] as Record<string, unknown>;
    expect(Object.keys(sent).sort()).toEqual(['auth', 'id', 'op', 'params']);
    expect(sent['op']).toBe('session.list');
    expect(sent['params']).toEqual({ machine: 'm1' });
    expect(sent['auth']).toEqual({ owner: 'owner-secret' });
    expect(typeof sent['id']).toBe('string');
  });

  it('uses the caller’s id for a deliberate retry and unique ids otherwise', async () => {
    const server = await startServer();
    const transport = connect(server);
    await until(transport, 'connected');
    await transport.request('status', {});
    await transport.request('status', {});
    await transport.request('mail.reply', { id: 'm_1', body: 'x' }, { id: 'retry-7' });
    const ids = server.received.map((r) => r['id']);
    expect(ids[0]).not.toBe(ids[1]);
    expect(ids[2]).toBe('retry-7');
  });

  it('puts `via` in the envelope for another computer and routes the lines that come back with it', async () => {
    const server = await startServer();
    const machine = '0123456789abcdef0123456789abcdef';
    server.answer = (req) => [
      JSON.stringify({ via: machine, event: 'sessions', data: { workspace: 'ws_x', machine, sessions: [] } }),
      JSON.stringify({ id: req['id'], ok: true, result: { machine_id: machine }, via: machine }),
    ];
    const transport = connect(server);
    await until(transport, 'connected');
    const here: string[] = [];
    const there: string[] = [];
    transport.onEvent((e) => here.push(e.event));
    transport.onViaEvent(machine, (e) => there.push(e.event));
    const result = await transport.request('status', {}, { via: machine });
    expect(result).toEqual({ machine_id: machine });
    expect(server.received[0]?.['via']).toBe(machine);
    expect(Object.keys(server.received[0] ?? {}).sort()).toEqual(['auth', 'id', 'op', 'params', 'via']);
    expect(there).toEqual(['sessions']);
    expect(here).toEqual([]);
  });

  it('rejects with the daemon’s error code', async () => {
    const server = await startServer();
    server.answer = (req) => [JSON.stringify({ id: req['id'], ok: false, error: { code: 'forbidden', message: 'typing needs the agent role' } })];
    const transport = connect(server);
    await until(transport, 'connected');
    const error = await transport.request('session.input', { session: 's_1', data: 'eA==' }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TransportError);
    expect((error as TransportError).code).toBe('forbidden');
    expect((error as TransportError).message).toBe('typing needs the agent role');
  });

  it('tells events from responses, also several messages in one frame, in any order', async () => {
    const server = await startServer();
    server.answer = (req) => [
      `${JSON.stringify({ event: 'inbox', data: { workspace: 'ws_x', items: [] } })}\n${JSON.stringify({ id: req['id'], ok: true, result: {} })}\n`,
    ];
    const transport = connect(server);
    const events: unknown[] = [];
    transport.onEvent((e) => events.push(e));
    await until(transport, 'connected');
    await transport.request('subscribe', { topics: ['inbox'] });
    expect(events).toEqual([{ event: 'inbox', data: { workspace: 'ws_x', items: [] } }]);
  });

  it('fails waiting requests when the socket closes, reconnects, and subscribes again', async () => {
    const server = await startServer();
    let hold = false;
    server.answer = (req) => (hold && req['op'] === 'login.wait' ? [] : [JSON.stringify({ id: req['id'], ok: true, result: {} })]);
    const transport = connect(server);
    await until(transport, 'connected');
    await transport.subscribe(['sessions', 'output'], 'ws_x');
    hold = true;
    const waiting = transport.request('login.wait', {}).catch((e: unknown) => e);
    await new Promise((r) => setTimeout(r, 20));
    for (const s of server.sockets) s.terminate();
    const error = await waiting;
    expect((error as TransportError).code).toBe('unavailable');
    hold = false;
    const before = server.received.length;
    await until(transport, 'connected');
    // The remembered subscription was sent again before `connected` was announced.
    const again = server.received.slice(before);
    expect(again.map((r) => r['op'])).toEqual(['subscribe']);
    expect(again[0]?.['params']).toEqual({ workspace: 'ws_x', topics: ['sessions', 'output'] });
  });

  it('refuses requests while disconnected', async () => {
    const server = await startServer();
    const transport = connect(server);
    const error = await transport.request('status', {}).catch((e: unknown) => e);
    expect((error as TransportError).code).toBe('unavailable');
  });
});
