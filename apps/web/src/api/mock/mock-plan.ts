// The plan of the demo world: `?mock=web&plan=new|trial|ending|paid|full|cancelled|past_due|unpaid|over|free`.
import type { InboxItem, PlaceResponse, PlanResponse, SharedWorkspace, WorkspaceId } from '../generated/index.ts';
import { PlanError, type PlanApi } from '../plan.ts';
import * as fx from './fixtures.ts';

const DAY = 86_400_000;
export type MockPlanKind = 'new' | 'trial' | 'ending' | 'paid' | 'full' | 'cancelled' | 'past_due' | 'unpaid' | 'over' | 'free';

const other = (n: number): WorkspaceId => `ws_${String(n).padStart(22, '0')}` as WorkspaceId;

function shared(n: number, sharing = true): SharedWorkspace[] {
  return Array.from({ length: n }, (_, i) => ({ workspace_id: i === 0 ? fx.WORKSPACE.id : other(i), since: 1 + i, sharing, people: 3 - (i % 3) }));
}

function subscribed(places: number, list: SharedWorkspace[], now: number): PlanResponse {
  return { state: 'paid', places, shared: list, until: now + 12 * DAY, can_pay: true, subscription: { places, amount: 2000 + 500 * Math.max(0, places - 5), period_start: now - 18 * DAY, period_end: now + 12 * DAY } };
}

export function mockPlanOf(kind: MockPlanKind, now = Date.now()): PlanResponse {
  switch (kind) {
    case 'new':
      return { state: 'new', places: 3, shared: [], can_pay: true };
    case 'trial':
      return { state: 'trial', places: 3, shared: shared(2), until: now + 4.5 * DAY, can_pay: true };
    case 'ending':
      return { state: 'trial', places: 3, shared: shared(2), until: now + 0.6 * DAY, can_pay: true };
    case 'paid':
      return subscribed(6, [...shared(5), { workspace_id: other(5), since: 9, sharing: false, off: true, people: 2 }], now);
    case 'full':
      // Every place is taken by another workspace: whoever asks for the one on screen needs one more.
      return subscribed(5, shared(6).slice(1), now);
    case 'cancelled': {
      const p = subscribed(5, shared(2), now);
      return { ...p, subscription: p.subscription ? { ...p.subscription, cancelled: true } : null };
    }
    case 'past_due':
      return { ...subscribed(5, shared(2), now), state: 'past_due', until: now + 5 * DAY };
    case 'unpaid':
      // The days after the failed charge are over, and the subscription is still there.
      return { ...subscribed(5, shared(2, false), now), state: 'over', places: 0, until: null };
    case 'over':
      return { state: 'over', places: 0, shared: shared(2, false), can_pay: true };
    case 'free':
      return { state: 'free', shared: shared(4), can_pay: true };
  }
}

/** A person who is no member yet asks to come into the demo workspace. */
export const PERSON_JOINS: InboxItem = {
  id: 'i_00000000000000aa',
  workspace: fx.WORKSPACE.id,
  created_at: Date.now(),
  item: { kind: 'machine_join', user_id: 'u_bo', name: 'Bo', email: 'bo@example.com', machine_id: '5c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f', machine_name: 'bo-laptop', key_fingerprint: '5c1d2e3f4a5b6c7d', via: 'code ABCD-EFGH', new_member: true },
};

export class MockPlan implements PlanApi {
  value: PlanResponse;
  /** The next change is answered with this status (a test, or `smurgPlan.failNext = 402` in the console). */
  failNext = 0;

  constructor(kind: MockPlanKind) {
    this.value = mockPlanOf(kind);
  }

  private fail(): void {
    const status = this.failNext;
    this.failNext = 0;
    if (status) throw new PlanError(status, `HTTP ${status}`);
  }
  get(): Promise<PlanResponse> {
    return Promise.resolve(this.value);
  }
  async refresh(): Promise<PlanResponse> {
    this.fail();
    return this.value;
  }
  async checkout(): Promise<string> {
    this.fail();
    return '#checkout';
  }
  async places(places: number, from: number): Promise<PlanResponse> {
    this.fail();
    const s = this.value.subscription;
    if (!s || s.places !== from) throw new PlanError(409, 'the plan has changed');
    this.value =
      places < s.places
        ? { ...this.value, subscription: { ...s, next_places: places } }
        : { ...this.value, places, subscription: { ...s, places, next_places: null, amount: 2000 + 500 * (places - 5) } };
    return this.value;
  }
  async sharing(workspace: WorkspaceId, on: boolean): Promise<PlaceResponse> {
    this.fail();
    const taken = this.value.shared.filter((w) => !w.off && w.workspace_id !== workspace).length;
    if (on && this.value.state !== 'over' && taken >= (this.value.places ?? Infinity)) return { granted: false, reason: 'plan_full' };
    this.value = { ...this.value, shared: this.value.shared.map((w) => (w.workspace_id === workspace ? { ...w, off: !on, sharing: on && this.value.state !== 'over' } : w)) };
    return { granted: true };
  }
  async cancel(cancel: boolean): Promise<PlanResponse> {
    this.fail();
    const s = this.value.subscription;
    if (!s) throw new PlanError(409, 'there is no subscription');
    this.value = { ...this.value, subscription: { ...s, cancelled: cancel } };
    return this.value;
  }
  async portal(): Promise<string> {
    this.fail();
    return '#portal';
  }
  loginAddress(): string {
    return '#login';
  }
}
