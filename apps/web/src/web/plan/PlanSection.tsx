// Settings, "Plan": what the account has (the trial, the subscription), its places and the workspaces that take them.
// Paying and the card are on the payment service's own page.
import { useEffect, useState, type ReactNode } from 'react';
import type { PlanResponse, PlanSubscription, SharedWorkspace } from '../../api/generated/index.ts';
import { useT } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { BASE_CENTS, EXTRA_CENTS, INCLUDED, MOST_PLACES, awaitingPayment, daysLeft, monthlyCents, placesTaken, plan, planApi, refreshPlan, todayCents, usePlan } from '../../state/plan.ts';
import { useStore } from '../../state/store.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { formatDay, formatDollars } from '../../ui/format.ts';
import { hueClass, initialOf } from '../../ui/hue.ts';
import { Button, cx } from '../../ui/kit.tsx';
import { goTo, planFailed, useWorkspaceName } from './actions.ts';

const TRIAL_DAYS = 7;

export function PlanSection() {
  const t = useT();
  const p = usePlan();
  const checking = useStore(awaitingPayment);
  useEffect(() => void refreshPlan(), []);
  if (!p) return null;
  return (
    <section className="plan" aria-labelledby="plan-title">
      <h3 id="plan-title" className="section-title">
        {t('plan.title')}
      </h3>
      {checking && (
        <p className="plan-checking" role="status">
          <span className="spinner" aria-hidden="true" />
          {t('plan.confirming')}
        </p>
      )}
      <Hero p={p} />
      {p.subscription && !p.subscription.cancelled && p.state === 'paid' && <Places p={p} s={p.subscription} />}
      <Shared p={p} />
      <p className="field-hint">{t('plan.foot')}</p>
      {p.can_pay && p.subscription && !p.subscription.cancelled && <Cancel s={p.subscription} />}
    </section>
  );
}

/**
 * What brings sharing back: a subscription; or, while there is one whose charge failed (also after the days it went
 * on), another card. A second subscription would be refused.
 */
export function usePayTo(p: PlanResponse | null): { to: 'checkout' | 'portal'; label: string } {
  const t = useT();
  const unpaid = p?.state === 'past_due' || (p?.state === 'over' && !!p.subscription);
  return unpaid ? { to: 'portal', label: t('plan.updateCard') } : { to: 'checkout', label: t('plan.upgrade') };
}

/** A button that leads to the payment service: busy until the browser has left. */
export function PayButton({ to, primary, large, small, children }: { to: 'checkout' | 'portal'; primary?: boolean; large?: boolean; small?: boolean; children: ReactNode }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  // Back with the browser's "back", the page may be the very one that was left (bfcache).
  useEffect(() => {
    const back = (event: PageTransitionEvent): void => void (event.persisted && setBusy(false));
    window.addEventListener('pageshow', back);
    return () => window.removeEventListener('pageshow', back);
  }, []);
  const go = async (): Promise<void> => {
    setBusy(true);
    if (!(await goTo(to))) setBusy(false);
  };
  return (
    <Button variant={primary ? 'primary' : 'secondary'} size={large ? 'lg' : small ? 'sm' : 'md'} disabled={busy} onClick={() => void go()}>
      {busy ? t('plan.opening') : children}
    </Button>
  );
}

function Hero({ p }: { p: PlanResponse }) {
  const t = useT();
  const s = p.subscription ?? null;
  const upgrade = p.can_pay && (
    <>
      <PayButton to="checkout" primary large>
        {t('plan.upgrade')}
      </PayButton>
      <span className="plan-price">{t('plan.price', { price: formatDollars(BASE_CENTS) })}</span>
    </>
  );
  const portal = p.can_pay && (
    <>
      <PayButton to="portal">{t('plan.portal')}</PayButton>
      <span className="plan-price">{t('plan.portalHint')}</span>
    </>
  );
  const amount = s && (
    <>
      {formatDollars(monthlyCents(s.places))} <small>{t('plan.perMonth')}</small>
    </>
  );
  const card = p.can_pay && (
    <>
      <PayButton to="portal" primary large>
        {t('plan.updateCard')}
      </PayButton>
      <span className="plan-price">{t('plan.portalHint')}</span>
    </>
  );
  switch (p.state) {
    case 'new':
      return <HeroBox kick={t('plan.kickTrial')} big={t('plan.newBig')} sub={t('plan.newSub', { n: p.places ?? 3 })} cta={upgrade} />;
    case 'trial': {
      const left = daysLeft(p.until ?? 0);
      return (
        <HeroBox kick={t('plan.kickTrial')} big={left === 1 ? t('plan.dayLeft') : t('plan.daysLeft', { n: left })} sub={t('plan.trialSub', { date: formatDay(p.until ?? 0) })} cta={upgrade}>
          <div className="plan-days" aria-hidden="true">
            {Array.from({ length: TRIAL_DAYS }, (_, i) => (
              <i key={i} className={cx(i >= TRIAL_DAYS - left && 'on')} />
            ))}
          </div>
        </HeroBox>
      );
    }
    case 'over':
      if (s) return <HeroBox tone="charge" kick={t('plan.kickCharge')} big={t('plan.overBig')} sub={t('plan.unpaidSub')} cta={card} />;
      return <HeroBox tone="stopped" kick={t('plan.kickOver')} big={t('plan.overBig')} sub={t('plan.overSub')} cta={upgrade} />;
    case 'paid':
      if (s?.cancelled) return <HeroBox tone="stopped" kick={t('plan.kickCancelled')} big={amount} sub={t('plan.cancelledSub', { date: formatDay(s.period_end) })} cta={p.can_pay && <Resume s={s} />} />;
      return <HeroBox tone="paid" kick={t('plan.kickPaid')} big={amount} sub={s && t('plan.paidSub', { date: formatDay(s.period_end), n: s.places })} cta={portal} />;
    case 'past_due':
      return (
        <HeroBox tone="charge" kick={t('plan.kickCharge')} big={amount} sub={t('plan.chargeSub', { date: formatDay(p.until ?? 0) })} cta={card} />
      );
    default:
      // Somebody who paid before they were let off sees that, and can end it below.
      return <HeroBox tone="paid" kick={t('plan.kickFree')} big={t('plan.freeBig')} sub={s && !s.cancelled ? t('plan.freePaysSub', { price: formatDollars(s.amount) }) : t('plan.freeSub')} cta={s && portal} />;
  }
}

function HeroBox({ tone, kick, big, sub, cta, children }: { tone?: 'paid' | 'stopped' | 'charge'; kick: string; big: ReactNode; sub: ReactNode; cta?: ReactNode; children?: ReactNode }) {
  return (
    <div className={cx('plan-hero', tone && `plan-hero-${tone}`)}>
      <div>
        <span className="plan-kick">{kick}</span>
        <p className="plan-big">{big}</p>
        <p className="plan-sub">{sub}</p>
      </div>
      {cta && <div className="plan-cta">{cta}</div>}
      {children}
    </div>
  );
}

function Resume({ s }: { s: PlanSubscription }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const resume = async (): Promise<void> => {
    setBusy(true);
    try {
      plan.set(await planApi().cancel(false));
      notify(t('plan.resumed'));
    } catch (error) {
      planFailed(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Button variant="primary" size="lg" disabled={busy} onClick={() => void resume()}>
        {t('plan.resume')}
      </Button>
      <span className="plan-price">{t('plan.price', { price: formatDollars(monthlyCents(s.next_places ?? s.places)) })}</span>
    </>
  );
}

function Cancel({ s }: { s: PlanSubscription }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const date = formatDay(s.period_end);
  const cancel = async (): Promise<void> => {
    if (!(await confirmAction({ title: t('plan.cancelTitle'), body: t('plan.cancelBody', { date }), confirm: t('plan.cancel'), cancel: t('plan.keep'), danger: true }))) return;
    setBusy(true);
    try {
      plan.set(await planApi().cancel(true));
      notify(t('plan.cancelled', { date }));
    } catch (error) {
      planFailed(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="plan-end">
      <Button variant="ghost" disabled={busy} onClick={() => void cancel()}>
        {t('plan.cancel')}
      </Button>
      <span className="field-hint">{t('plan.cancelHint', { date })}</span>
    </div>
  );
}

/** How many shared workspaces are paid for: one more is charged at once, one fewer counts from the next period on. */
function Places({ p, s }: { p: PlanResponse; s: PlanSubscription }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const wanted = s.next_places ?? s.places;
  const date = formatDay(s.period_end);
  const change = async (n: number): Promise<void> => {
    const monthly = formatDollars(monthlyCents(n));
    const yes = await confirmAction(
      n > s.places
        ? { title: t('plan.moreTitle', { n }), body: t('plan.moreBody', { today: formatDollars(todayCents(p, n - s.places)), date, monthly }), confirm: t('plan.moreConfirm') }
        : n === s.places
          ? { title: t('plan.stay', { n }), body: t('plan.stayBody'), confirm: t('plan.stayConfirm') }
          : { title: t('plan.fewerTitle', { n }), body: t('plan.fewerBody', { date, n, monthly }), confirm: t('plan.fewerConfirm') },
    );
    if (!yes) return;
    setBusy(true);
    try {
      plan.set(await planApi().places(n, s.places));
    } catch (error) {
      planFailed(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="plan-card plan-step">
      <div>
        <strong>{t('plan.places')}</strong>
        <p>{t('plan.placesHint', { price: formatDollars(EXTRA_CENTS) })}</p>
        {wanted !== s.places && <p className="plan-next">{t('plan.placesNext', { date, n: wanted })}</p>}
      </div>
      {p.can_pay && (
        <span className="plan-step-ctl">
          <Button aria-label={t('plan.fewer')} disabled={busy || wanted <= INCLUDED} onClick={() => void change(wanted - 1)}>
            −
          </Button>
          <b>{wanted}</b>
          <Button aria-label={t('plan.more')} disabled={busy || wanted >= MOST_PLACES} onClick={() => void change(wanted + 1)}>
            ＋
          </Button>
        </span>
      )}
    </div>
  );
}

function Shared({ p }: { p: PlanResponse }) {
  const t = useT();
  const taken = placesTaken(p);
  return (
    <div className="plan-card">
      <header>
        <strong>{t('plan.shared')}</strong>
        {p.state !== 'over' && <span className="plan-count">{typeof p.places === 'number' ? t('plan.count', { taken, n: p.places }) : t('plan.countOpen', { taken })}</span>}
      </header>
      {p.shared.length === 0 ? (
        <p className="plan-none">{t('plan.none')}</p>
      ) : (
        <ul>
          {p.shared.map((w) => (
            <Row key={w.workspace_id} w={w} over={p.state === 'over'} />
          ))}
        </ul>
      )}
    </div>
  );
}

function Row({ w, over }: { w: SharedWorkspace; over: boolean }) {
  const t = useT();
  const nameOf = useWorkspaceName();
  const [busy, setBusy] = useState(false);
  const name = nameOf(w.workspace_id);
  const off = w.off === true;
  const toggle = async (): Promise<void> => {
    if (w.sharing && !(await confirmAction({ title: t('plan.stopTitle', { name }), body: t('plan.stopBody'), confirm: t('plan.stopConfirm'), danger: true }))) return;
    setBusy(true);
    try {
      const r = await planApi().sharing(w.workspace_id, off);
      if (!r.granted) notify(t('plan.noPlace'), 'error');
      await refreshPlan();
    } catch (error) {
      planFailed(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <li className="plan-row">
      <span className={cx('tile-icon chip', hueClass(w.workspace_id))} aria-hidden="true">
        {initialOf(name)}
      </span>
      <div className="plan-row-text">
        <strong>{name}</strong>
        <p>{off ? t('plan.rowOff') : !w.sharing ? t(over ? 'plan.rowOver' : 'plan.rowNoPlace') : w.people === 1 ? t('plan.peopleOne') : t('plan.people', { n: w.people })}</p>
      </div>
      <label className="plan-switch">
        <span>{off ? t('plan.off') : w.sharing ? t('plan.on') : t('plan.waiting')}</span>
        <input type="checkbox" role="switch" aria-label={t('plan.switch', { name })} checked={!off} disabled={busy} onChange={() => void toggle()} />
      </label>
    </li>
  );
}
