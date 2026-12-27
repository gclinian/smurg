// The account's plan as the page last heard it, and what follows from it. One for the page, not one per computer
// shown: the plan is the account's. Null where there is none (development, an own relay, before the first answer).
import type { PlanResponse, WorkspaceId } from '../api/generated/index.ts';
import type { PlanApi } from '../api/plan.ts';
import { createStore, useStore } from './store.ts';

/** What the plan costs, in US cents a month (crates/smurg-proto/src/relay.rs, `price`). */
export const BASE_CENTS = 2000;
export const EXTRA_CENTS = 500;
export const INCLUDED = 5;
export const MOST_PLACES = 100;

const DAY_MS = 86_400_000;
const POLL_MS = 5 * 60_000;
/** A new member is told to the relay a moment after the owner let them in. */
const SOON_MS = [2_000, 15_000];
const PAID_EVERY_MS = 3_000;
const PAID_TRIES = 20;

export const plan = createStore<PlanResponse | null>(null);
/** The person is back from the payment page, and the relay has not heard of the payment yet. */
export const awaitingPayment = createStore(false);
let api: PlanApi | null = null;

export function planApi(): PlanApi {
  if (!api) throw new Error('no plan here');
  return api;
}

/** Follows the plan until the returned function is called. */
export function startPlan(with_: PlanApi): () => void {
  api = with_;
  void refreshPlan();
  const timer = setInterval(() => void (document.visibilityState === 'visible' && refreshPlan()), POLL_MS);
  const seen = (): void => void (document.visibilityState === 'visible' && refreshPlan());
  document.addEventListener('visibilitychange', seen);
  return () => {
    clearInterval(timer);
    document.removeEventListener('visibilitychange', seen);
    if (api === with_) api = null;
    plan.set(null);
    awaitingPayment.set(false);
  };
}

/** Asks again; what is known stays when the relay does not answer. */
export async function refreshPlan(): Promise<void> {
  const asked = api;
  if (!asked) return;
  try {
    const next = await asked.get();
    if (api === asked) plan.set(next);
  } catch {
    // An older relay, or none reached now: the next time.
  }
}

export function refreshPlanSoon(): void {
  if (api) for (const ms of SOON_MS) setTimeout(() => void refreshPlan(), ms);
}

/** After the payment page: true once the relay knows of the subscription. */
export async function awaitPayment(everyMs = PAID_EVERY_MS): Promise<boolean> {
  const asked = api;
  if (!asked) return false;
  awaitingPayment.set(true);
  try {
    for (let i = 0; i < PAID_TRIES && api === asked; i++) {
      if (i > 0) await new Promise((r) => setTimeout(r, everyMs));
      const next = await asked.refresh().catch(() => null);
      if (next && api === asked) plan.set(next);
      if (next?.subscription) return true;
    }
    return false;
  } finally {
    awaitingPayment.set(false);
  }
}

/** The plan, where the account has one to look at. */
export function usePlan(): PlanResponse | null {
  return useStore(plan, shownPlan);
}

export function shownPlan(p: PlanResponse | null): PlanResponse | null {
  return p === null || p.state === 'none' || p.state === 'later' ? null : p;
}

/** Whole days until `until`, the last one counted as one. */
export function daysLeft(until: number, now = Date.now()): number {
  return Math.max(1, Math.ceil((until - now) / DAY_MS));
}

export function monthlyCents(places: number): number {
  return BASE_CENTS + EXTRA_CENTS * Math.max(0, places - INCLUDED);
}

/** What `more` places cost today: the days that are left of the period. */
export function todayCents(p: PlanResponse, more: number, now = Date.now()): number {
  const s = p.subscription;
  if (!s || more <= 0) return 0;
  const left = Math.min(1, Math.max(0, (s.period_end - now) / Math.max(1, s.period_end - s.period_start)));
  return Math.round(EXTRA_CENTS * more * left);
}

/** Places in use: a workspace its owner stopped sharing takes none. */
export function placesTaken(p: PlanResponse): number {
  return p.shared.filter((w) => !w.off).length;
}

/** The workspaces of the account that others cannot come into now. */
export function stoppedWorkspaces(p: PlanResponse | null): readonly WorkspaceId[] {
  return shownPlan(p)?.shared.filter((w) => !w.sharing).map((w) => w.workspace_id) ?? [];
}

/**
 * Whether a new person can be let into `workspace`: `free` (yes); `add` (after one more place is paid); or not, because
 * the trial has no more places (`trial`), sharing is over (`over`), the owner stopped sharing it (`off`), the
 * subscription ends with its period (`cancelled`), or its last charge failed (`charge`).
 */
export type Room = 'free' | 'add' | 'trial' | 'over' | 'off' | 'cancelled' | 'charge';
export function roomFor(p: PlanResponse | null, workspace: WorkspaceId | null): Room {
  if (!shownPlan(p) || !p || p.state === 'free' || p.state === 'new') return 'free';
  const here = p.shared.find((w) => w.workspace_id === workspace);
  if (here?.off) return 'off';
  if (p.state === 'over') return 'over';
  if (here?.sharing) return 'free';
  const others = p.shared.filter((w) => !w.off && w.workspace_id !== workspace).length;
  if (typeof p.places !== 'number' || others < p.places) return 'free';
  if (p.state === 'trial') return 'trial';
  if (p.state === 'past_due') return 'charge';
  return p.subscription?.cancelled ? 'cancelled' : 'add';
}

const TOLD_KEY = 'smurg.plan.told';

/** The person has never been told that sharing starts the trial. */
export function trialNoticeDue(): boolean {
  if (plan.get()?.state !== 'new') return false;
  try {
    return globalThis.localStorage?.getItem(TOLD_KEY) !== '1';
  } catch {
    return true;
  }
}

export function trialNoticeRead(): void {
  try {
    globalThis.localStorage?.setItem(TOLD_KEY, '1');
  } catch {
    // storage unavailable: said again the next time
  }
}
