// What the hosted page shows before and instead of the app: the login (or the sign-up: the same step with other
// words, the account is made at the first login), a relay that does not answer, and a tab that another one took over.
import { useState, type ReactNode } from 'react';
import { locale, useT } from '../i18n/i18n.ts';
import { Button } from '../ui/kit.tsx';

export function siteAddress(): string {
  return locale.get() === 'zh-TW' ? 'https://smurg.ai/zh-TW' : 'https://smurg.ai';
}

/** The page around a card in its middle: the name at the top (the way to smurg.ai), the links at the bottom. */
function Front({ children, fine }: { children: ReactNode; fine?: ReactNode }) {
  const t = useT();
  const site = siteAddress();
  return (
    <main className="auth">
      <header className="auth-top">
        <a className="brand auth-brand" href={`${site}/`} aria-label="smurg">
          <span className="brand-mark" aria-hidden="true" />
          smurg
        </a>
      </header>
      <div className="auth-middle">
        <section className="auth-card">{children}</section>
        {fine}
      </div>
      <footer className="auth-foot">
        <a href={`${site}/`}>{t('web.about')}</a>
        <a href={`${site}/privacy/`}>{t('web.privacy')}</a>
        <a href="/third-party-notices.txt">{t('web.licenses')}</a>
      </footer>
    </main>
  );
}

/** Google's mark, as its sign-in guidelines draw it. */
function GoogleMark() {
  return (
    <svg className="auth-google-mark" width="18" height="18" viewBox="0 0 18 18" aria-hidden="true" focusable="false">
      <path fill="#4285F4" d="M17.64 9.2c0-.64-.06-1.25-.16-1.84H9v3.48h4.84a4.14 4.14 0 0 1-1.8 2.72v2.26h2.92c1.7-1.57 2.68-3.88 2.68-6.62z" />
      <path fill="#34A853" d="M9 18c2.43 0 4.47-.8 5.96-2.18l-2.92-2.26c-.8.54-1.84.86-3.04.86-2.34 0-4.33-1.58-5.04-3.71H.96v2.33A9 9 0 0 0 9 18z" />
      <path fill="#FBBC05" d="M3.96 10.71A5.4 5.4 0 0 1 3.68 9c0-.6.1-1.17.28-1.71V4.96H.96A9 9 0 0 0 0 9c0 1.45.35 2.83.96 4.04l3-2.33z" />
      <path fill="#EA4335" d="M9 3.58c1.32 0 2.5.45 3.44 1.35l2.58-2.59C13.46.89 11.43 0 9 0A9 9 0 0 0 .96 4.96l3 2.33C4.67 5.16 6.66 3.58 9 3.58z" />
    </svg>
  );
}

/**
 * `joining`: the person came with a code or a link. `signup`: they came to make an account (the site's "Sign up").
 * Both ways lead to the same login at the relay: an account is made the first time a person logs in.
 */
export function Login({ relay, joining, signup = false }: { relay: string; joining: boolean; signup?: boolean }) {
  const t = useT();
  const [creating, setCreating] = useState(signup);
  const login = (): void => {
    // Back to the bare page: what the address held is kept in this tab (links.ts), not sent to the relay.
    const query = new URLSearchParams(window.location.search);
    query.delete('signup');
    const search = query.toString();
    const back = `${window.location.origin}/${search ? `?${search}` : ''}`;
    // `notice`: this page says that the address is kept (`web.loginFine`). The relay keeps none without it.
    window.location.assign(`${relay}/auth/web?return_to=${encodeURIComponent(back)}&notice=1`);
  };
  return (
    <Front
      fine={
        <p className="auth-fine">
          {t('web.loginFine')} <a href={`${siteAddress()}/privacy/`}>{t('web.privacy')}</a>
        </p>
      }
    >
      <span className="brand-mark auth-mark" aria-hidden="true" />
      <h1>{joining ? t('web.loginTitleJoining') : creating ? t('web.signupTitle') : t('web.loginTitle')}</h1>
      <p className="auth-lead">{t('web.loginLead')}</p>
      <button type="button" className="btn btn-lg auth-google" onClick={login}>
        <GoogleMark />
        <span>{t('web.loginButton')}</span>
      </button>
      <p className="auth-switch">
        {creating ? t('web.haveAccount') : t('web.noAccount')}{' '}
        <button type="button" className="link" onClick={() => setCreating(!creating)}>
          {creating ? t('web.toLogin') : t('web.toSignup')}
        </button>
      </p>
    </Front>
  );
}

export function Unreachable({ onRetry }: { onRetry: () => void }) {
  const t = useT();
  return (
    <Front>
      <span className="brand-mark auth-mark" aria-hidden="true" />
      <h1>{t('web.unreachableTitle')}</h1>
      <p className="auth-lead">{t('web.unreachableLead')}</p>
      <Button variant="primary" size="lg" onClick={onRetry}>
        {t('common.retry')}
      </Button>
    </Front>
  );
}

export function OtherTab({ onUseHere }: { onUseHere: () => void }) {
  const t = useT();
  return (
    <Front>
      <span className="brand-mark auth-mark" aria-hidden="true" />
      <h1>{t('web.otherTabTitle')}</h1>
      <p className="auth-lead">{t('web.otherTabLead')}</p>
      <Button variant="primary" size="lg" onClick={onUseHere}>
        {t('web.otherTabUse')}
      </Button>
    </Front>
  );
}
