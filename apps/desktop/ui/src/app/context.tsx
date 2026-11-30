import { createContext, useContext, type ReactNode } from 'react';
import type { AppModel } from '../state/model.ts';
import type { Store } from '../state/store.ts';
import type { UiState } from '../state/ui.ts';
import { ConfirmHost } from '../ui/confirm.tsx';

export interface AppServices {
  readonly model: AppModel;
  readonly ui: Store<UiState>;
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

export function useApp(): AppServices {
  const services = useContext(Context);
  if (!services) throw new Error('useApp outside AppProvider');
  return services;
}
