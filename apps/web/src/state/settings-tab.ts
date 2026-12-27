// Which page of the person's Settings is shown (screens/settings/Settings.tsx).
import { createStore } from './store.ts';

export type SettingsTab = 'join' | 'computers' | 'account' | 'plan' | 'preferences';
export const settingsTab = createStore<SettingsTab>('account');
