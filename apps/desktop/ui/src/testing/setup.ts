// vitest setup: React's act() environment, English unless a test picks zh-TW, DOM cleanup, fresh storage.
import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach } from 'vitest';
import { setLocale } from '../i18n/i18n.ts';
import { notices } from '../state/notices.ts';
import { resetUpdateState } from '../state/update.ts';
import { pendingConfirm } from '../ui/confirm.tsx';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

beforeEach(() => {
  setLocale('en');
});

afterEach(() => {
  notices.set([]);
  pendingConfirm.get()?.resolve(false);
  pendingConfirm.set(null);
  if (typeof document === 'undefined') return;
  cleanup();
  try {
    window.localStorage.clear();
  } catch {
    // no storage in this environment
  }
  resetUpdateState();
});
