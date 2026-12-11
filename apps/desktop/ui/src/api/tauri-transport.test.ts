import { describe, expect, it } from 'vitest';
import { SHELL_EVENTS, TauriTransport, type InvokeFn, type ListenFn } from './tauri-transport.ts';
import { TransportError, type ConnectionState } from './transport.ts';

function fakeShell(initial: ConnectionState = { state: 'connected' }, link: string | null = null) {
  const handlers = new Map<string, (event: { payload: unknown }) => void>();
  const calls: { command: string; args?: Record<string, unknown> }[] = [];
  let answer: (args: Record<string, unknown>) => unknown = () => ({});
  const invoke: InvokeFn = async (command, args) => {
    calls.push(args ? { command, args } : { command });
    if (command === 'connection_state') return initial;
    if (command === 'take_pending_link') return link;
    if (command === 'request') return answer(args ?? {});
    throw new Error(`unknown command ${command}`);
  };
  const listen: ListenFn = async (event, handler) => {
    handlers.set(event, handler);
    return () => handlers.delete(event);
  };
  return {
    invoke,
    listen,
    calls,
    emit: (event: string, payload: unknown) => handlers.get(event)?.({ payload }),
    setAnswer: (fn: typeof answer) => (answer = fn),
    handlers,
  };
}

describe('TauriTransport', () => {
  it('invokes `request` with {op, params} only: the shell adds the id and the token', async () => {
    const shell = fakeShell();
    shell.setAnswer(() => ({ items: [] }));
    const transport = new TauriTransport(shell);
    await transport.ready;
    const result = await transport.request('inbox.list', { workspace: 'ws_x' });
    expect(result).toEqual({ items: [] });
    const call = shell.calls.find((c) => c.command === 'request');
    expect(call?.args).toEqual({ op: 'inbox.list', params: { workspace: 'ws_x' } });
    expect(JSON.stringify(shell.calls)).not.toContain('owner');
  });

  it('passes a retry id through', async () => {
    const shell = fakeShell();
    const transport = new TauriTransport(shell);
    await transport.ready;
    await transport.request('mail.reply', { id: 'm_1', body: 'ok' }, { id: 'retry-1' });
    expect(shell.calls.at(-1)?.args).toEqual({ op: 'mail.reply', params: { id: 'm_1', body: 'ok' }, id: 'retry-1' });
  });

  it('passes `via` for another computer, and gives that computer’s events only to its own listeners', async () => {
    const shell = fakeShell();
    const transport = new TauriTransport(shell);
    await transport.ready;
    const machine = '0123456789abcdef0123456789abcdef';
    await transport.request('status', {}, { via: machine });
    expect(shell.calls.at(-1)?.args).toEqual({ op: 'status', params: {}, via: machine });
    const here: string[] = [];
    const there: string[] = [];
    transport.onEvent((e) => here.push(e.event));
    transport.onViaEvent(machine, (e) => there.push(e.event));
    transport.onViaEvent('ffffffffffffffffffffffffffffffff', (e) => there.push(`other:${e.event}`));
    shell.emit(SHELL_EVENTS.daemon, { via: machine, event: 'sessions', data: { workspace: 'ws_x', machine, sessions: [] } });
    shell.emit(SHELL_EVENTS.daemon, { event: 'inbox', data: { workspace: 'ws_x', items: [] } });
    shell.emit(SHELL_EVENTS.daemon, { via: machine, event: 'via', data: { machine, reason: 'b-box is not online now' } });
    expect(here).toEqual(['inbox']);
    expect(there).toEqual(['sessions', 'via']);
  });

  it('turns the shell’s {code, message} rejection into a TransportError', async () => {
    const shell = fakeShell();
    shell.setAnswer(() => {
      throw { code: 'daemon_not_running', message: 'not connected to the smurg daemon' };
    });
    const transport = new TauriTransport(shell);
    await transport.ready;
    const error = await transport.request('status', {}).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TransportError);
    expect((error as TransportError).code).toBe('daemon_not_running');
  });

  it('reads the state on load, follows changes, and subscribes again after a reconnect', async () => {
    const shell = fakeShell({ state: 'starting_daemon' });
    const transport = new TauriTransport(shell);
    const states: string[] = [];
    transport.onConnection((s) => states.push(s.state));
    await transport.ready;
    expect(transport.connection().state).toBe('starting_daemon');
    shell.emit(SHELL_EVENTS.connection, { state: 'connected' });
    await transport.subscribe(['sessions'], 'ws_x');
    shell.emit(SHELL_EVENTS.connection, { state: 'disconnected', retry_in_ms: 250, message: 'gone' });
    shell.emit(SHELL_EVENTS.connection, { state: 'connected' });
    await new Promise((r) => setTimeout(r, 0));
    const subscribes = shell.calls.filter((c) => c.args?.['op'] === 'subscribe');
    expect(subscribes).toHaveLength(2);
    expect(subscribes[1]?.args?.['params']).toEqual({ workspace: 'ws_x', topics: ['sessions'] });
    expect(states).toEqual(['starting_daemon', 'connected', 'disconnected', 'connected']);
    // Garbage on the connection channel is ignored.
    shell.emit(SHELL_EVENTS.connection, { state: 'exploded' });
    expect(transport.connection().state).toBe('connected');
  });

  it('takes the shell’s no_smurg state (no smurg 0.8 found) as it is, on load and later', async () => {
    const lost: ConnectionState = { state: 'no_smurg', message: 'smurg 0.8 was not found next to the app or on PATH; /home/x/.local/bin/smurg is smurg 0.7.0', rejected: [{ path: '/home/x/.local/bin/smurg', version: 'smurg 0.7.0 (protocol v6, daemon 0.7.0, node 22.23.4)' }] };
    const shell = fakeShell(lost);
    const transport = new TauriTransport({ invoke: shell.invoke, listen: shell.listen });
    await transport.ready;
    expect(transport.connection()).toEqual(lost);
    shell.emit(SHELL_EVENTS.connection, { state: 'connected' });
    expect(transport.connection().state).toBe('connected');
    shell.emit(SHELL_EVENTS.connection, lost);
    expect(transport.connection().state).toBe('no_smurg');
    transport.close();
  });

  it('forwards daemon events and ignores what is not an event', async () => {
    const shell = fakeShell();
    const transport = new TauriTransport(shell);
    const events: unknown[] = [];
    transport.onEvent((e) => events.push(e));
    await transport.ready;
    shell.emit(SHELL_EVENTS.daemon, { event: 'tasks', data: { workspace: 'ws_x', task: { id: 't_1' } } });
    shell.emit(SHELL_EVENTS.daemon, { id: 1, ok: true });
    shell.emit(SHELL_EVENTS.daemon, 'nope');
    expect(events).toEqual([{ event: 'tasks', data: { workspace: 'ws_x', task: { id: 't_1' } } }]);
  });

  it('hands over a link that started the app and links that arrive later', async () => {
    const shell = fakeShell({ state: 'connected' }, 'smurg://join?link=x');
    const transport = new TauriTransport(shell);
    const links: string[] = [];
    transport.onDeepLink((l) => links.push(l));
    await transport.ready;
    await new Promise((r) => setTimeout(r, 0));
    shell.emit(SHELL_EVENTS.deepLink, 'smurg://relay.example/join/ws_x');
    expect(links).toEqual(['smurg://join?link=x', 'smurg://relay.example/join/ws_x']);
  });

  it('asks the shell for its version and for the update check; the shell rejects a failed check with a string', async () => {
    const info = { current: '0.8.5', newest: '0.8.6', available: true, download: 'https://smurg.ai/download/smurg-desktop-linux-x64.deb', notes: 'https://github.com/gclinian/smurg/releases/tag/v0.8.6' };
    let check: () => unknown = () => info;
    const invoke: InvokeFn = async (command) => {
      if (command === 'app_version') return '0.8.5';
      if (command === 'check_update') return check();
      if (command === 'connection_state') return { state: 'connected' };
      return null;
    };
    const transport = new TauriTransport({ invoke, listen: async () => () => {} });
    await transport.ready;
    expect(await transport.appVersion()).toBe('0.8.5');
    expect(await transport.checkUpdate()).toEqual(info);
    check = () => {
      throw 'the newest release could not be found';
    };
    await expect(transport.checkUpdate()).rejects.toMatchObject({ code: 'unavailable', message: 'the newest release could not be found' });
    check = () => ({ current: '0.8.5' });
    await expect(transport.checkUpdate()).rejects.toBeInstanceOf(TransportError);
  });

  it('stops listening when closed', async () => {
    const shell = fakeShell();
    const transport = new TauriTransport(shell);
    await transport.ready;
    expect(shell.handlers.size).toBe(3);
    transport.close();
    expect(shell.handlers.size).toBe(0);
  });
});
