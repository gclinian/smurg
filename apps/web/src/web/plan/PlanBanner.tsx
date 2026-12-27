// The one line about the plan on the home page: only while something is about to stop, or has stopped.
import type { PlanResponse } from '../../api/generated/index.ts';
import { useT } from '../../i18n/i18n.ts';
import { daysLeft, usePlan } from '../../state/plan.ts';
import { formatDay } from '../../ui/format.ts';
import { Button } from '../../ui/kit.tsx';
import { PayButton } from './PlanSection.tsx';
import { useOpenPlan, useWorkspaceName } from './actions.ts';

/** From how many days before its end on the trial is spoken of. */
const SOON_DAYS = 3;

type What = 'trial' | 'charge' | 'over' | 'places';

export function bannerOf(p: PlanResponse | null, now = Date.now()): What | null {
  if (!p) return null;
  if (p.state === 'past_due') return 'charge';
  if (!p.shared.some((w) => !w.off)) return null;
  if (p.state === 'over') return 'over';
  if (p.state === 'trial') return daysLeft(p.until ?? 0, now) <= SOON_DAYS ? 'trial' : null;
  return p.shared.some((w) => !w.off && !w.sharing) ? 'places' : null;
}

export function PlanBanner() {
  const t = useT();
  const p = usePlan();
  const nameOf = useWorkspaceName();
  const open = useOpenPlan();
  const what = bannerOf(p);
  if (!p || !what) return null;
  const named = p.shared.filter((w) => !w.off && (what !== 'places' || !w.sharing)).map((w) => nameOf(w.workspace_id));
  const names = named.join(t('plan.nameSep'));
  const date = formatDay(p.until ?? 0);
  const left = daysLeft(p.until ?? 0);
  const [head, body] =
    what === 'trial'
      ? [left === 1 ? t('plan.bannerDay') : t('plan.bannerDays', { n: left }), t('plan.bannerTrial', { date, names })]
      : what === 'charge'
        ? [t('plan.bannerCharge'), t('plan.chargeSub', { date })]
        : what === 'over'
          ? [t('plan.bannerOver'), t('plan.bannerOverBody', { names })]
          : [t('plan.bannerNoPlace'), t('plan.bannerOverBody', { names })];
  return (
    <div className="plan-banner" role="status">
      <p>
        <strong>{head}</strong> {body}
      </p>
      <Button onClick={open}>{t('plan.see')}</Button>
      {p.can_pay && (what === 'trial' || what === 'over') && (
        <PayButton to="checkout" primary>
          {t('plan.upgrade')}
        </PayButton>
      )}
      {p.can_pay && what === 'charge' && (
        <PayButton to="portal" primary>
          {t('plan.updateCard')}
        </PayButton>
      )}
    </div>
  );
}
