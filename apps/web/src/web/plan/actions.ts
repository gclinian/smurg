// What the plan's buttons do, wherever they are: the plan tab, the home page's banner, a card of the inbox.
import { useEffect, useMemo } from 'react';
import type { StatusResult, WorkspaceId } from '../../api/generated/index.ts';
import { PlanError } from '../../api/plan.ts';
import { useApp } from '../../app/context.tsx';
import { useNavigation } from '../../app/navigation.ts';
import { t, useT } from '../../i18n/i18n.ts';
import { notify } from '../../state/notices.ts';
import { BASE_CENTS, INCLUDED, awaitPayment, plan, planApi, refreshPlan, shownPlan, trialNoticeDue, trialNoticeRead } from '../../state/plan.ts';
import { settingsTab } from '../../state/settings-tab.ts';
import { useStore } from '../../state/store.ts';
import { confirmAction } from '../../ui/confirm.tsx';
import { formatDollars } from '../../ui/format.ts';
import { siteAddress } from '../Login.tsx';
import { pendingPlan } from '../home-state.ts';
import { homeWorkspaces } from '../workspaces.ts';

/** Says what went wrong; when the relay knows better than the page, the page asks again. */
export function planFailed(error: unknown): void {
  const status = error instanceof PlanError ? error.status : -1;
  if (status === 409) void refreshPlan();
  if (status === 401) return void logInAgain();
  notify(
    status === 402
      ? t('plan.errCard')
      : status === 409
        ? t('plan.errChanged')
        : status === 429
          ? t('plan.errMany')
          : status === 0 || status === 502 || status === 503
            ? t('plan.errLater')
            : t('plan.errOther', { message: error instanceof Error ? error.message : String(error) }),
    'error',
  );
}

/** This browser's login is over, or from before the relay told a browser's from a computer's: only a new one may pay. */
async function logInAgain(): Promise<void> {
  const yes = await confirmAction({ title: t('plan.errLoginTitle'), body: t('plan.errLogin'), confirm: t('plan.errLoginGo') });
  if (yes) window.location.assign(planApi().loginAddress());
}

/** Goes to a page of the payment service. True while the browser is on its way there. */
export async function goTo(page: 'checkout' | 'portal'): Promise<boolean> {
  try {
    window.location.assign(await planApi()[page]());
    return true;
  } catch (error) {
    planFailed(error);
    return false;
  }
}

/** Opens Settings at the plan. */
export function useOpenPlan(): () => void {
  const go = useNavigation();
  return () => {
    settingsTab.set('plan');
    go.openSettings();
  };
}

/** The page was opened for the plan (`?plan`): its tab, and after paying the wait for the relay to hear of it. */
export function usePlanAddress(): void {
  const asked = useStore(pendingPlan);
  const known = useStore(plan, (p) => p !== null);
  const open = useOpenPlan();
  useEffect(() => {
    if (asked === null || !known) return;
    pendingPlan.set(null);
    if (shownPlan(plan.get())) open();
    if (asked === 'paid') void awaitPayment().then((paid) => notify(paid ? t('plan.paid') : t('plan.paidLate')));
  });
}

/** The names of the account's workspaces, as far as this page knows them. */
export function useWorkspaceName(): (id: WorkspaceId) => string {
  const { local } = useApp();
  const status: StatusResult | null = useStore(local.status);
  const tr = useT();
  const names = useMemo(() => new Map(homeWorkspaces(status).map((w) => [w.id, w.name])), [status]);
  return (id) => names.get(id) ?? tr('plan.unknownWorkspace', { id: id.slice(0, 9) });
}

export function pricingPage(): string {
  return `${siteAddress()}/pricing/`;
}

/** Before the first invite of an account: what sharing starts, and what it costs later. False: not now. */
export async function beforeInvite(): Promise<boolean> {
  if (!trialNoticeDue()) return true;
  const yes = await confirmAction({
    title: t('plan.firstTitle'),
    body: t('plan.firstBody', { price: formatDollars(BASE_CENTS), n: INCLUDED }),
    confirm: t('plan.firstConfirm'),
    more: { label: t('plan.seePrices'), url: pricingPage() },
  });
  if (yes) trialNoticeRead();
  return yes;
}

