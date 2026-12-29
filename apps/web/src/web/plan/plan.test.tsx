// The account's plan in the hosted page: what the tab, the home page's line and the inbox's card say and do in each
// state, and that nothing of it is there without a plan.
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MockPlan, PERSON_JOINS, mockPlanOf, type MockPlanKind } from '../../api/mock/mock-plan.ts';
import { MockTransport } from '../../api/mock/mock-transport.ts';
import { API_CODE } from '../../api/generated/limits.ts';
import { PlanError, RelayPlan } from '../../api/plan.ts';
import { setLocale } from '../../i18n/i18n.ts';
import { InboxCard } from '../../screens/InboxPanel.tsx';
import { CodeSection } from '../../screens/settings/CodeSection.tsx';
import { Settings } from '../../screens/settings/Settings.tsx';
import { notices } from '../../state/notices.ts';
import { awaitPayment, daysLeft, monthlyCents, plan, roomFor, startPlan, todayCents } from '../../state/plan.ts';
import { settingsTab } from '../../state/settings-tab.ts';
import { withApp } from '../../testing/render.tsx';
import { Home } from '../Home.tsx';
import { keepPlan, planFromAddress, takePlan } from '../links.ts';
import { PlanBanner, bannerOf } from './PlanBanner.tsx';

let stop = (): void => {};
function onPlan(kind: MockPlanKind): MockPlan {
  const api = new MockPlan(kind);
  stop = startPlan(api);
  return api;
}

const web = () => withApp(new MockTransport({ web: true }));

beforeEach(() => {
  setLocale('en');
  localStorage.clear();
  notices.set([]);
  settingsTab.set('plan');
});
afterEach(() => {
  stop();
  stop = () => {};
  vi.unstubAllGlobals();
});

async function openTab(kind: MockPlanKind) {
  const api = onPlan(kind);
  const app = await web();
  app.renderApp(<Settings />);
  await screen.findByRole('heading', { name: 'Plan' });
  return { api, app, user: userEvent.setup() };
}

describe('the plan’s tab', () => {
  it('is not there without a plan: an own relay, or development', async () => {
    const app = await web();
    app.renderApp(<Settings />);
    expect(screen.queryByRole('button', { name: 'Plan' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Account' })).toBeTruthy();
  });

  it('leads to the card, not to a second subscription, when the charge failed for good', async () => {
    const assign = vi.fn();
    vi.stubGlobal('location', { ...window.location, assign });
    const { app, user } = await openTab('unpaid');
    expect(screen.queryByRole('button', { name: 'Upgrade' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Update card' }));
    expect(assign).toHaveBeenCalledWith('#portal');
    app.renderApp(<PlanBanner />);
    expect(screen.getByText('The charge failed and sharing has stopped.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Upgrade' })).toBeNull();
  });

  it('asks for a new login when the relay does not take this one for paying', async () => {
    const assign = vi.fn();
    vi.stubGlobal('location', { ...window.location, assign });
    const { api, user } = await openTab('trial');
    api.failNext = 401;
    await user.click(screen.getByRole('button', { name: 'Upgrade' }));
    await user.click(await screen.findByRole('button', { name: 'Log in' }));
    expect(assign).toHaveBeenCalledWith('#login');
  });

  it('shows the trial and leads to the payment page', async () => {
    const assign = vi.fn();
    const { user } = await openTab('trial');
    expect(screen.getByText('5 days left')).toBeTruthy();
    expect(screen.getByText('2 of 3 places')).toBeTruthy();
    expect(screen.getByText('checkout-app')).toBeTruthy();
    vi.stubGlobal('location', { assign });
    await user.click(screen.getByRole('button', { name: 'Upgrade' }));
    await waitFor(() => expect(assign).toHaveBeenCalledWith('#checkout'));
  });

  it('says what one more place costs before it is charged, and does nothing on "Cancel"', async () => {
    const { api, user } = await openTab('paid');
    expect(screen.getByText('US$25')).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'One more place' }));
    const ask = await screen.findByRole('dialog');
    expect(ask.textContent).toMatch(/Today: US\$2(\.00)?, .*Then US\$30 a month/);
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    expect(api.value.places).toBe(6);
    await user.click(screen.getByRole('button', { name: 'One more place' }));
    await user.click(await screen.findByRole('button', { name: 'Pay and add' }));
    expect(await screen.findByText('5 of 7 places')).toBeTruthy();
  });

  it('takes a place away from the next month on, and not below the five', async () => {
    const { user } = await openTab('paid');
    await user.click(screen.getByRole('button', { name: 'One place fewer' }));
    await user.click(await screen.findByRole('button', { name: 'Reduce' }));
    expect(await screen.findByText(/^From .* on: 5\.$/)).toBeTruthy();
    expect((screen.getByRole('button', { name: 'One place fewer' }) as HTMLButtonElement).disabled).toBe(true);
    // Back up to what is paid: no charge is spoken of.
    await user.click(screen.getByRole('button', { name: 'One more place' }));
    expect((await screen.findByRole('dialog')).textContent).toContain('nothing is charged today');
  });

  it('says that the card was not charged, and keeps the number', async () => {
    const { api, user } = await openTab('paid');
    api.failNext = 402;
    await user.click(screen.getByRole('button', { name: 'One more place' }));
    await user.click(await screen.findByRole('button', { name: 'Pay and add' }));
    await waitFor(() => expect(notices.get().at(-1)?.text).toContain('Your card was not charged'));
    expect(screen.getByText('5 of 6 places')).toBeTruthy();
  });

  it('stops sharing a workspace after asking, and turns it on again', async () => {
    const { user } = await openTab('trial');
    const row = (): HTMLInputElement => screen.getByRole('switch', { name: 'Share checkout-app' });
    await user.click(row());
    await user.click(await screen.findByRole('button', { name: 'Stop sharing' }));
    await waitFor(() => expect(row().checked).toBe(false));
    expect(screen.getByText('1 of 3 places')).toBeTruthy();
    await user.click(row());
    await waitFor(() => expect(row().checked).toBe(true));
  });

  it('cancels after asking, says until when, and resumes', async () => {
    const { api, user } = await openTab('paid');
    await user.click(screen.getByRole('button', { name: 'Cancel subscription' }));
    const ask = await screen.findByRole('dialog');
    await user.click(within(ask).getByRole('button', { name: 'Keep it' }));
    expect(api.value.subscription?.cancelled).toBeFalsy();
    await user.click(screen.getByRole('button', { name: 'Cancel subscription' }));
    await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Cancel subscription' }));
    expect(await screen.findByText('Cancelled')).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Resume subscription' }));
    expect(await screen.findByText('Subscribed')).toBeTruthy();
  });

  it('offers no payment on a relay that takes none', async () => {
    const { api } = await openTab('over');
    act(() => plan.set({ ...api.value, can_pay: false }));
    expect(screen.queryByRole('button', { name: 'Upgrade' })).toBeNull();
    expect(screen.getByText('Others cannot connect now')).toBeTruthy();
  });
});

describe('the home page', () => {
  it('speaks of the plan only when something is about to stop or has stopped', () => {
    const of = (kind: MockPlanKind) => bannerOf(mockPlanOf(kind));
    expect([of('new'), of('trial'), of('ending'), of('paid'), of('cancelled'), of('past_due'), of('unpaid'), of('over'), of('free')]).toEqual([null, null, 'trial', null, null, 'charge', 'over', 'over', null]);
    expect(bannerOf(null)).toBeNull();
    // Nobody is stopped by the end of a trial with nothing shared.
    expect(bannerOf({ ...mockPlanOf('over'), shared: [] })).toBeNull();
  });

  it('names the workspaces, opens the plan, and marks what is not shared', async () => {
    onPlan('over');
    settingsTab.set('account');
    const app = await web();
    app.renderApp(<Home />);
    expect((await screen.findByText('Sharing has stopped.')).parentElement?.textContent).toContain('checkout-app');
    expect(screen.getByText('Not shared now')).toBeTruthy();
    await userEvent.setup().click(screen.getByRole('button', { name: 'See plan' }));
    expect(settingsTab.get()).toBe('plan');
    expect(app.services.ui.get().view).toBe('settings');
  });

  it('is written in Chinese too', async () => {
    setLocale('zh-TW');
    onPlan('ending');
    const app = await web();
    app.renderApp(<PlanBanner />);
    expect((await screen.findByText('試用只剩最後一天。')).parentElement?.textContent).toMatch(/\d+ 月 \d+ 日起，其他人會連不進 checkout-app、工作區 ws_0+…。/);
  });
});

describe('a person who asks to join', () => {
  it('needs one more place when all are taken: paid first, then let in', async () => {
    const api = onPlan('full');
    const app = await web();
    app.mock.inbox.push(PERSON_JOINS);
    app.renderApp(<InboxCard item={PERSON_JOINS} />);
    const order: string[] = [];
    const places = vi.spyOn(api, 'places').mockImplementation(async (n) => (order.push(`places ${n}`), mockPlanOf('paid')));
    const answered = vi.spyOn(app.services.model, 'answerInbox').mockImplementation(async (_, a) => void order.push(a));
    expect(await screen.findByText(/All your 5 places are in use. Letting Bo in takes one more/)).toBeTruthy();
    await userEvent.setup().click(screen.getByRole('button', { name: 'Add US$5 a month and allow' }));
    await waitFor(() => expect(order).toEqual(['places 6', 'allow']));
    // Not paid: not let in.
    places.mockRejectedValueOnce(new PlanError(402, 'declined'));
    act(() => plan.set(mockPlanOf('full')));
    await userEvent.setup().click(await screen.findByRole('button', { name: 'Add US$5 a month and allow' }));
    await waitFor(() => expect(notices.get().at(-1)?.text).toContain('Your card was not charged'));
    expect(answered).toHaveBeenCalledTimes(1);
  });

  it('is simply let in when there is a place, or no plan', async () => {
    const app = await web();
    app.renderApp(<InboxCard item={PERSON_JOINS} />);
    expect(screen.getByRole('button', { name: 'Allow' })).toBeTruthy();
  });

  it('knows what stands in the way', () => {
    const at = (kind: MockPlanKind, ws = 'ws_other' as never) => roomFor(mockPlanOf(kind), ws);
    expect([at('new'), at('trial'), at('paid'), at('full'), at('over'), at('free')]).toEqual(['free', 'free', 'free', 'add', 'over', 'free']);
    const trial = mockPlanOf('trial');
    expect(roomFor({ ...trial, places: 2 }, 'ws_other' as never)).toBe('trial');
    // One that is shared already takes no other place.
    expect(roomFor({ ...trial, places: 2 }, trial.shared[0]?.workspace_id ?? null)).toBe('free');
    expect(roomFor({ ...mockPlanOf('cancelled'), places: 2 }, 'ws_other' as never)).toBe('cancelled');
    expect(roomFor({ ...mockPlanOf('past_due'), places: 2 }, 'ws_other' as never)).toBe('charge');
  });
});

describe('the first invite', () => {
  it('says once what sharing starts, before the code is made', async () => {
    onPlan('new');
    const app = await web();
    await waitFor(() => expect(plan.get()).not.toBeNull());
    const real = app.mock.request.bind(app.mock) as (op: string, params: unknown) => Promise<unknown>;
    vi.spyOn(app.mock, 'request').mockImplementation(((op: string, params: unknown) => (op.startsWith('code.') ? Promise.resolve({ code: op === 'code.new' ? 'ABCD-EFGH' : null, page: null }) : real(op, params))) as never);
    // The demo daemon is one from before the codes.
    app.services.model.status.set((s) => (s ? { ...s, api: API_CODE } : s));
    app.renderApp(<CodeSection />);
    const user = userEvent.setup();
    const make = await screen.findByRole('button', { name: 'Make a code' });
    await user.click(make);
    const ask = await screen.findByRole('dialog', { name: 'Your free 7 days start when somebody joins' });
    expect(within(ask).getByRole('link', { name: 'See prices' }).getAttribute('href')).toBe('https://smurg.ai/pricing/');
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText('ABCD-EFGH')).toBeNull();
    await user.click(make);
    await user.click(await screen.findByRole('button', { name: 'OK, make the invite' }));
    expect(await screen.findByText('ABCD-EFGH')).toBeTruthy();
    expect(localStorage.getItem('smurg.plan.told')).toBe('1');
  });
});

describe('the sums', () => {
  it('count the days that are left', () => {
    const now = 1_800_000_000_000;
    expect([daysLeft(now + 1, now), daysLeft(now + 86_400_000, now), daysLeft(now + 86_400_001, now), daysLeft(now - 5, now)]).toEqual([1, 1, 2, 1]);
    expect([monthlyCents(5), monthlyCents(6), monthlyCents(8)]).toEqual([2000, 2500, 3500]);
    const paid = mockPlanOf('paid', now);
    expect([todayCents(paid, 1, now), todayCents(paid, 2, now), todayCents(paid, 1, now + 1e12), todayCents(mockPlanOf('trial', now), 1, now)]).toEqual([200, 400, 0, 0]);
  });
});

describe('the address of the page', () => {
  it('opens the plan, and loses the payment service’s token at once', () => {
    expect([planFromAddress('https://w.example/?plan'), planFromAddress('https://w.example/?plan=paid&customer_session_token=x'), planFromAddress('https://w.example/?code=A')]).toEqual(['show', 'paid', null]);
    window.history.replaceState(null, '', '/?signup&plan=paid&customer_session_token=polar_cst_secret');
    keepPlan();
    expect(window.location.search).toBe('?signup');
    expect([takePlan(), takePlan()]).toEqual(['paid', null]);
    window.history.replaceState(null, '', '/?code=ABCD-EFGH&customer_session_token=polar_cst_secret');
    keepPlan();
    expect(window.location.search).toBe('?code=ABCD-EFGH');
    expect(takePlan()).toBeNull();
    window.history.replaceState(null, '', '/');
  });

  it('waits for the relay to hear of the payment', async () => {
    const api = onPlan('trial');
    let asked = 0;
    vi.spyOn(api, 'refresh').mockImplementation(async () => {
      if (++asked === 1) throw new PlanError(503, 'later');
      return mockPlanOf(asked < 3 ? 'trial' : 'paid');
    });
    expect(await awaitPayment(1)).toBe(true);
    expect([asked, plan.get()?.state]).toEqual([3, 'paid']);
  });
});

describe('the relay', () => {
  it('is asked with the browser’s login, and its refusal keeps the status', async () => {
    const fetch = vi.fn(async (_url: string, _init?: RequestInit) => new Response(JSON.stringify({ url: 'https://pay.example/1' })));
    vi.stubGlobal('fetch', fetch);
    const relay = new RelayPlan('https://relay.example');
    expect(await relay.checkout()).toBe('https://pay.example/1');
    expect(fetch.mock.calls[0]?.[0]).toBe('https://relay.example/api/plan/checkout');
    expect(fetch.mock.calls[0]?.[1]).toMatchObject({ method: 'POST', credentials: 'include', body: '{}' });
    fetch.mockResolvedValueOnce(new Response(JSON.stringify({ error: 'conflict', message: 'cancelled' }), { status: 409 }));
    await expect(relay.places(6, 5)).rejects.toMatchObject({ status: 409, message: 'cancelled' });
    fetch.mockRejectedValueOnce(new TypeError('offline'));
    await expect(relay.get()).rejects.toMatchObject({ status: 0 });
  });
});

