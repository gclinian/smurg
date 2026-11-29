// Which transport the app uses:
//  1. `pnpm dev:mock` (Vite mode `mock`) or `?mock` in the page address: the in-memory fake daemon;
//  2. inside the Tauri webview: the shell;
//  3. otherwise the daemon's --ui-bridge WebSocket: `?bridge=<port>&token=<owner token>` in the page address, or
//     VITE_SMURG_BRIDGE (ws://127.0.0.1:<port>/) and VITE_SMURG_TOKEN at dev-server start.
import { MockTransport } from './mock/mock-transport.ts';
import { TauriTransport, inTauri } from './tauri-transport.ts';
import type { Transport } from './transport.ts';
import { WsTransport } from './ws-transport.ts';

export interface TransportChoice {
  readonly transport: Transport | null;
  /** Why none could be made (no bridge address or token). */
  readonly problem?: 'no_bridge';
}

export function createTransport(location: Location, env: ImportMetaEnv): TransportChoice {
  const query = new URLSearchParams(location.search);
  if (env.MODE === 'mock' || query.has('mock')) {
    return { transport: new MockTransport({ live: true, latencyMs: 30, empty: query.get('mock') === 'empty' }) };
  }
  if (inTauri()) return { transport: new TauriTransport() };
  const port = query.get('bridge');
  const url = port ? `ws://127.0.0.1:${port}/` : (env['VITE_SMURG_BRIDGE'] as string | undefined);
  const token = query.get('token') ?? (env['VITE_SMURG_TOKEN'] as string | undefined);
  if (!url || !token) return { transport: null, problem: 'no_bridge' };
  return { transport: new WsTransport({ url, token }) };
}
