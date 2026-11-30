import { render, type RenderResult } from '@testing-library/react';
import type { ReactNode } from 'react';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { AppProvider, type AppServices } from '../app/context.tsx';
import { AppModel } from '../state/model.ts';
import { createUiStore } from '../state/ui.ts';

/** A loaded app model over the mock daemon, and a render function with the app's services. */
export async function withApp(mock = new MockTransport()): Promise<{ services: AppServices; mock: MockTransport; renderApp: (node: ReactNode) => RenderResult }> {
  const model = new AppModel(mock);
  model.start();
  for (let i = 0; i < 50 && model.load.get().state !== 'ready'; i++) await new Promise((r) => setTimeout(r, 0));
  if (model.load.get().state !== 'ready') throw new Error(`the model did not load: ${JSON.stringify(model.load.get())}`);
  const services: AppServices = { model, ui: createUiStore(), openLink: () => {} };
  return { services, mock, renderApp: (node) => render(<AppProvider services={services}>{node}</AppProvider>) };
}
