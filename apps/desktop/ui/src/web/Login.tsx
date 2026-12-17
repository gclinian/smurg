// What the hosted page shows before and instead of the app: the login, a relay that does not answer, and a tab that
// another one took over.
import type { ReactNode } from 'react';
import { locale, useT } from '../i18n/i18n.ts';
import { Button } from '../ui/kit.tsx';

function Front({ children }: { children: ReactNode }) {
  return (
    <main className="front">
      <span className="brand front-brand" aria-label="smurg">
        <span className="brand-mark" aria-hidden="true" />
        smurg
      </span>
      {children}
    </main>
  );
}

/** `joining`: the person came with a code or a link. */
export function Login({ relay, joining }: { relay: string; joining: boolean }) {
  const t = useT();
  const site = locale.get() === 'zh-TW' ? 'https://smurg.ai/zh-TW' : 'https://smurg.ai';
  const login = (): void => {
    // Back to the bare page: what the address held is kept in this tab (links.ts), not sent to the relay.
    const back = `${window.location.origin}/${window.location.search}`;
    window.location.assign(`${relay}/auth/web?return_to=${encodeURIComponent(back)}`);
  };
  return (
    <Front>
      <h1>{joining ? t('web.loginTitleJoining') : t('web.loginTitle')}</h1>
      <p>{t('web.loginLead')}</p>
      <Button variant="primary" onClick={login}>
        {t('web.loginButton')}
      </Button>
      <p className="front-links">
        <a href={`${site}/`}>{t('web.about')}</a>
        <a href={`${site}/privacy/`}>{t('web.privacy')}</a>
        <a href="/third-party-notices.txt">{t('web.licenses')}</a>
      </p>
    </Front>
  );
}

export function Unreachable({ onRetry }: { onRetry: () => void }) {
  const t = useT();
  return (
    <Front>
      <h1>{t('web.unreachableTitle')}</h1>
      <p>{t('web.unreachableLead')}</p>
      <Button variant="primary" onClick={onRetry}>
        {t('common.retry')}
      </Button>
    </Front>
  );
}

export function OtherTab({ onUseHere }: { onUseHere: () => void }) {
  const t = useT();
  return (
    <Front>
      <h1>{t('web.otherTabTitle')}</h1>
      <p>{t('web.otherTabLead')}</p>
      <Button variant="primary" onClick={onUseHere}>
        {t('web.otherTabUse')}
      </Button>
    </Front>
  );
}
