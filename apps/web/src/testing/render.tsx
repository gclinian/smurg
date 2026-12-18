import { render, type RenderResult } from '@testing-library/react';
import type { ReactNode } from 'react';
import { MockTransport } from '../api/mock/mock-transport.ts';
import { AppProvider, ViewsProvider, type AppServices } from '../app/context.tsx';
import { ComputerViews, type ComputerViewsOptions } from '../state/computers.ts';
import { AppModel } from '../state/model.ts';

/** Waits until a model has loaded (or says why not). */
export async function loaded(model: AppModel): Promise<void> {
  for (let i = 0; i < 50 && model.load.get().state !== 'ready'; i++) await new Promise((r) => setTimeout(r, 0));
  if (model.load.get().state !== 'ready') throw new Error(`the model did not load: ${JSON.stringify(model.load.get())}`);
}

/**
 * A loaded app model of this computer over the mock daemon, and a render function with the app's services
 * (`renderApp`: this computer, fixed; `renderWindow`: the services follow the computer shown, as in the app).
 */
export async function withApp(
  mock = new MockTransport(),
  options: ComputerViewsOptions = {},
): Promise<{ services: AppServices; views: ComputerViews; mock: MockTransport; renderApp: (node: ReactNode) => RenderResult; renderWindow: (node: ReactNode) => RenderResult }> {
  const model = new AppModel(mock, { local: true });
  model.start();
  await loaded(model);
  const views = new ComputerViews(model, mock, options);
  const services: AppServices = { local: model, model, machine: null, ui: views.current.get().ui, views, openLink: () => {} };
  return {
    services,
    views,
    mock,
    renderApp: (node) => render(<AppProvider services={services}>{node}</AppProvider>),
    renderWindow: (node) =>
      render(
        <ViewsProvider views={views} openLink={services.openLink}>
          {node}
        </ViewsProvider>,
      ),
  };
}
