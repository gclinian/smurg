// The account's button at the end of the top bar: who is logged in, and the way to Settings and out.
import { useEffect, useRef, useState } from 'react';
import { explainError } from '../api/refusals.ts';
import { useT } from '../i18n/i18n.ts';
import { notify } from '../state/notices.ts';
import { useStore } from '../state/store.ts';
import { hueClass } from '../ui/hue.ts';
import { Icon } from '../ui/icons.tsx';
import { cx } from '../ui/kit.tsx';
import { useApp, useWeb } from './context.tsx';
import { useNavigation } from './navigation.ts';

/** One or two letters for the round picture of a person: the first letters of the first and the last word. */
export function initials(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  const first = [...(words[0] ?? '')][0] ?? '';
  const last = words.length > 1 ? ([...(words[words.length - 1] ?? '')][0] ?? '') : '';
  return (first + last).toUpperCase() || '?';
}

export function AccountMenu() {
  const { local } = useApp();
  const { web } = useWeb();
  const t = useT();
  const nav = useNavigation();
  const account = useStore(local.status, (s) => s?.account ?? null);
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onDown = (event: PointerEvent): void => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      setOpen(false);
      root.current?.querySelector<HTMLButtonElement>('.account-btn')?.focus();
    };
    window.addEventListener('pointerdown', onDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointerdown', onDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [open]);
  if (!account) return null;
  const go = (what: 'home' | 'settings'): void => {
    setOpen(false);
    if (what === 'home') nav.home();
    else nav.openSettings();
  };
  const logOut = (): void => {
    setOpen(false);
    local.transport.request('login.logout', {}).catch((error: unknown) => notify(explainError(error), 'error'));
  };
  return (
    <div className="account" ref={root}>
      <button type="button" className="account-btn" aria-haspopup="menu" aria-expanded={open} aria-label={t('account.menu', { name: account.name })} title={account.name} onClick={() => setOpen(!open)}>
        <span className={cx('avatar', 'chip', hueClass(account.user_id))} aria-hidden="true">
          {initials(account.name)}
        </span>
      </button>
      {open && (
        <div className="menu" role="menu" aria-label={t('account.menu', { name: account.name })}>
          <div className="menu-head">
            <span className={cx('avatar', 'avatar-lg', 'chip', hueClass(account.user_id))} aria-hidden="true">
              {initials(account.name)}
            </span>
            <span className="menu-who">
              <strong>{account.name}</strong>
              <span>{account.email}</span>
            </span>
          </div>
          {web && (
            <button type="button" role="menuitem" className="menu-item" onClick={() => go('home')}>
              <Icon name="home" />
              {t('web.home')}
            </button>
          )}
          <button type="button" role="menuitem" className="menu-item" onClick={() => go('settings')}>
            <Icon name="settings" />
            {t('view.settings')}
          </button>
          <div className="menu-line" role="separator" />
          <button type="button" role="menuitem" className="menu-item" onClick={logOut}>
            <Icon name="logout" />
            {t('account.logout')}
          </button>
        </div>
      )}
    </div>
  );
}
