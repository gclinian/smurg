import { createContext, useContext, useMemo, type ReactNode } from 'react';
import type { MachineId } from '../api/generated/index.ts';
import type { ComputerViews } from '../state/computers.ts';
import type { AppModel } from '../state/model.ts';
import { useStore, type Store } from '../state/store.ts';
import type { UiState } from '../state/ui.ts';
import { ConfirmHost } from '../ui/confirm.tsx';

export interface AppServices {
  /** This computer's own daemon, always: the account, updates, the Computers settings, the connection pill. */
  readonly local: AppModel;
  /** The computer the window shows: `local` itself, or another computer of the account (`machine`). */
  readonly model: AppModel;
  /** The computer shown; null for this one. */
  readonly machine: MachineId | null;
  readonly ui: Store<UiState>;
  /** Switches the computer shown. */
  readonly views: ComputerViews;
  /** Opens a web link from terminal output or a page (Tauri: copied, no opener is exposed to the webview). */
  readonly openLink: (url: string) => void;
}

const Context = createContext<AppServices | null>(null);

export function AppProvider({ services, children }: { services: AppServices; children: ReactNode }) {
  return (
    <Context.Provider value={services}>
      {children}
      <ConfirmHost />
    </Context.Provider>
  );
}

/**
 * The services of the computer shown now. A switch of computer gives a new model and `ui` store, and everything
 * under it is mounted again (its `key`), so no screen keeps state of the computer it showed before.
 */
export function ViewsProvider({ views, openLink, children }: { views: ComputerViews; openLink: (url: string) => void; children: ReactNode }) {
  const view = useStore(views.current);
  const services = useMemo<AppServices>(() => ({ local: views.local, model: view.model, machine: view.machine, ui: view.ui, views, openLink }), [view, views, openLink]);
  return (
    <AppProvider key={view.machine ?? 'local'} services={services}>
      {children}
    </AppProvider>
  );
}

/**
 * `web`: this is the hosted page (src/web/), with no smurg of its own computer behind it. `browser`: and it shows the
 * workspaces this browser itself is in, not those of a computer of the account.
 */
export function useWeb(): { web: boolean; browser: boolean } {
  const { local, machine } = useApp();
  const web = local.transport.kind === 'web';
  return { web, browser: web && machine === null };
}

export function useApp(): AppServices {
  const services = useContext(Context);
  if (!services) throw new Error('useApp outside AppProvider');
  return services;
}
