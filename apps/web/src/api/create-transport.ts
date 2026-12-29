// Which transport the app uses:
//  1. `pnpm dev:mock` (Vite mode `mock`) or `?mock` in the page address: the in-memory fake daemon;
//  2. otherwise the daemon's --ui-bridge WebSocket: `?bridge=<port>&token=<owner token>` in the page address, or
//     VITE_SMURG_BRIDGE (ws://127.0.0.1:<port>/) and VITE_SMURG_TOKEN at dev-server start.
// The mock is loaded only when it is used (a dynamic import): its demo world and its Yjs documents stay out of the
// app's first chunk.
import type { Transport } from './transport.ts';
import type { MockPlanKind } from './mock/mock-plan.ts';
import { WsTransport } from './ws-transport.ts';

export interface TransportChoice {
  readonly transport: Transport | null;
  /** Why none could be made (no bridge address or token). */
  readonly problem?: 'no_bridge';
}

export async function createTransport(location: Location, env: ImportMetaEnv): Promise<TransportChoice> {
  const query = new URLSearchParams(location.search);
  if (env.MODE === 'mock' || query.has('mock')) {
    const { MockTransport } = await import('./mock/mock-transport.ts');
    // `?mock=web`, `?mock=web-empty`: the hosted page's screens on the demo data (a browser, logged in).
    const what = query.get('mock') ?? '';
    // `?mock=web-new`: as a person who just made their account sees it (no computer yet).
    const mock = new MockTransport({ live: true, latencyMs: 30, empty: what.endsWith('empty') || what === 'web-new', web: what.startsWith('web') });
    if (what === 'web-new') mock.computers.clear();
    // `&plan=trial` and so on: the account's plan (mock-plan.ts names them); without it there is none.
    const kind = query.get('plan');
    if (mock.kind === 'web' && kind) {
      const [{ MockPlan, PERSON_JOINS }, { startPlan }] = await Promise.all([import('./mock/mock-plan.ts'), import('../state/plan.ts')]);
      const plan = new MockPlan(kind as MockPlanKind);
      startPlan(plan);
      // Somebody new asks to join: what the card says depends on the plan.
      mock.inbox.push(PERSON_JOINS);
      (globalThis as { smurgPlan?: unknown }).smurgPlan = plan;
    }
    // For trying things out in the browser console: smurgMock.setMachineOnline(…), smurgMock.simulateRestart(), …
    (globalThis as { smurgMock?: unknown }).smurgMock = mock;
    return { transport: mock };
  }
  const port = query.get('bridge');
  const url = port ? `ws://127.0.0.1:${port}/` : (env['VITE_SMURG_BRIDGE'] as string | undefined);
  const token = query.get('token') ?? (env['VITE_SMURG_TOKEN'] as string | undefined);
  if (!url || !token) return { transport: null, problem: 'no_bridge' };
  return { transport: new WsTransport({ url, token }) };
}
