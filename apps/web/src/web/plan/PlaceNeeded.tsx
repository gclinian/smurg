// A person asks to join, and the plan has no place for the workspace: what it takes, on the inbox's card. With one more
// place the person is let in as soon as it is paid.
import { useState } from 'react';
import { useT, type Key } from '../../i18n/i18n.ts';
import { EXTRA_CENTS, monthlyCents, plan, planApi, todayCents, usePlan, type Room } from '../../state/plan.ts';
import { formatDay, formatDollars } from '../../ui/format.ts';
import { Button } from '../../ui/kit.tsx';
import { PayButton, usePayTo } from './PlanSection.tsx';
import { planFailed, useOpenPlan } from './actions.ts';

const WHY: Record<Exclude<Room, 'free' | 'add'>, Key> = {
  trial: 'plan.cardTrial',
  over: 'plan.cardOver',
  off: 'plan.cardOff',
  cancelled: 'plan.cardCancelled',
  charge: 'plan.cardCharge',
};

export function PlaceNeeded({ room, name, busy, onAllow, onDeny }: { room: Exclude<Room, 'free'>; name: string; busy: boolean; onAllow: () => Promise<unknown>; onDeny: () => void }) {
  const t = useT();
  const p = usePlan();
  const pay = usePayTo(p);
  const open = useOpenPlan();
  const [paying, setPaying] = useState(false);
  if (!p) return null;
  const s = p.subscription ?? null;
  const deny = (
    <Button variant="danger" size="sm" disabled={busy || paying} onClick={onDeny}>
      {t('inbox.deny')}
    </Button>
  );
  if (room !== 'add' || !s) {
    return (
      <>
        <p className="card-text-plain">{t(room === 'add' ? 'plan.cardTrial' : room === 'over' && pay.to === 'portal' ? 'plan.cardUnpaid' : WHY[room], { name, n: p.places ?? 0 })}</p>
        <div className="card-actions">
          {p.can_pay && (room === 'trial' || room === 'over') && (
            <PayButton to={pay.to} primary small>
              {pay.label}
            </PayButton>
          )}
          <Button size="sm" onClick={open}>
            {t('plan.see')}
          </Button>
          {deny}
        </div>
      </>
    );
  }
  const places = s.places + 1;
  const add = async (): Promise<void> => {
    setPaying(true);
    try {
      plan.set(await planApi().places(places, s.places));
      await onAllow();
    } catch (error) {
      planFailed(error);
    } finally {
      setPaying(false);
    }
  };
  return (
    <>
      <p className="card-text-plain">{t('plan.cardAdd', { n: s.places, name })}</p>
      <dl className="plan-sum">
        <dt>{t('plan.cardToday', { date: formatDay(s.period_end) })}</dt>
        <dd>{formatDollars(todayCents(p, 1))}</dd>
        <dt>{t('plan.cardMonthly')}</dt>
        <dd>{formatDollars(monthlyCents(places))}</dd>
      </dl>
      <div className="card-actions">
        <Button variant="primary" size="sm" disabled={busy || paying} onClick={() => void add()}>
          {t('plan.cardAllow', { price: formatDollars(EXTRA_CENTS) })}
        </Button>
        {deny}
      </div>
      <p className="card-note">{t('plan.cardNote', { name })}</p>
    </>
  );
}
