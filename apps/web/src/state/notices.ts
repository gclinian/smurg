// Short messages after an action (a refused grant, a copied link). Errors stay until dismissed; others go after
// a few seconds.
import { createStore } from './store.ts';

export interface Notice {
  readonly id: number;
  readonly tone: 'info' | 'error';
  readonly text: string;
}

export const notices = createStore<readonly Notice[]>([]);
let next = 1;

export function notify(text: string, tone: Notice['tone'] = 'info'): number {
  const id = next++;
  notices.set((all) => [...all.slice(-3), { id, tone, text }]);
  if (tone === 'info') setTimeout(() => dismiss(id), 5000);
  return id;
}

export function dismiss(id: number): void {
  notices.set((all) => all.filter((n) => n.id !== id));
}
