//! Paying, over HTTP, against a payment service in memory that answers like Polar's sandbox did.

use super::*;
use crate::billing::{Billing, BillingConfig};
use crate::notices::{Mailer, Most, Notice, due, round};
use crate::plan::{self as plans, GRACE_MS, NEWS_MS};
use crate::stats::MemoryStats;
use crate::stats::day_of;
use std::collections::BTreeMap;

const PAGE: &str = "https://web.test";
const PRODUCT: &str = "product-1";
const SECRET: &str = "whsec_dGVzdA==";
const ANN: &str = "dev:ann@example.com";

/// Polar and the mailing service.
#[derive(Default)]
struct World {
    subs: BTreeMap<String, Value>,
    card_works: bool,
    down: bool,
    mails: Vec<(String, Value)>,
    mail_status: u16,
    seen: Vec<String>,
    checkout: Value,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<World>>, Arc<AtomicU64>);

fn iso(ms: u64) -> String {
    let s = ms / 1000 % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}.{:03}Z",
        day_of(ms),
        s / 3600,
        s / 60 % 60,
        s % 60,
        ms % 1000
    )
}

impl Fake {
    fn new(clock: &Arc<AtomicU64>) -> Fake {
        let w = World {
            card_works: true,
            mail_status: 200,
            ..World::default()
        };
        Fake(Arc::new(Mutex::new(w)), clock.clone())
    }
    fn now(&self) -> u64 {
        self.1.load(Ordering::SeqCst)
    }
    /// The account paid on the payment page.
    fn pay(&self, account: &str, places: u64) -> String {
        let (now, mut w) = (self.now(), self.0.lock().unwrap());
        let id = format!("sub-{}", w.subs.len() + 1);
        let v = json!({
            "id": id, "status": "active", "units": places, "amount": 2000 + 500 * (places - 5),
            "current_period_start": iso(now), "current_period_end": iso(now + 30 * DAY),
            "created_at": iso(now), "modified_at": iso(now), "past_due_at": null,
            "cancel_at_period_end": false, "pending_update": null, "product_id": PRODUCT,
            "customer": { "external_id": account },
        });
        w.subs.insert(id.clone(), v);
        id
    }
    fn set(&self, id: &str, what: Value) {
        let (now, mut w) = (self.now(), self.0.lock().unwrap());
        let s = w.subs.get_mut(id).unwrap();
        for (k, v) in what.as_object().unwrap() {
            s[k] = v.clone();
        }
        s["modified_at"] = json!(iso(now));
    }
    fn answer(&self, method: &str, path: &str, body: Option<Value>, once: Option<String>) -> (u16, Value) {
        let now = self.now();
        let mut w = self.0.lock().unwrap();
        w.seen.push(format!("{method} {path}"));
        if path == "/emails" {
            let status = w.mail_status;
            if status == 200 {
                w.mails.push((once.unwrap(), body.unwrap()));
            }
            return (status, json!({}));
        }
        if w.down {
            return (503, json!({}));
        }
        let body = body.unwrap_or_default();
        if let Some(q) = path.strip_prefix("/v1/subscriptions/?") {
            assert!(q.contains(&format!("product_id={PRODUCT}")), "{q}");
            let who = q
                .split('&')
                .find_map(|p| p.strip_prefix("external_customer_id="))
                .unwrap();
            let items: Vec<_> = w
                .subs
                .values()
                .filter(|s| s["customer"]["external_id"] == who)
                .cloned()
                .collect();
            return (200, json!({ "items": items }));
        }
        if path == "/v1/checkouts/" {
            w.checkout = body;
            return (201, json!({ "url": "https://pay.test/c" }));
        }
        if path == "/v1/customer-sessions/" {
            return (
                201,
                json!({ "customer_portal_url": "https://pay.test/portal?token=x" }),
            );
        }
        let works = w.card_works;
        let s = w
            .subs
            .get_mut(path.strip_prefix("/v1/subscriptions/").unwrap())
            .unwrap();
        if let Some(c) = body.get("cancel_at_period_end") {
            s["cancel_at_period_end"] = c.clone();
        } else if s["cancel_at_period_end"] == true {
            return (403, json!({ "error": "AlreadyCanceledSubscription" }));
        } else if body["proration_behavior"] == "next_period" {
            s["pending_update"] = json!({ "units": body["units"] });
        } else if works {
            s["units"] = body["units"].clone();
            s["amount"] = json!(2000 + 500 * (body["units"].as_u64().unwrap() - 5));
            s["pending_update"] = Value::Null;
        } else {
            return (402, json!({ "error": "PaymentFailed" }));
        }
        s["modified_at"] = json!(iso(now));
        (200, s.clone())
    }
}

impl JsonApi for Fake {
    fn request(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
        once: Option<String>,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>> {
        let (status, v) = self.answer(method, &path, body, once);
        let body = serde_json::to_vec(&v).unwrap();
        Box::pin(async move { Ok(OutboundResponse { status, body }) })
    }
}

struct Shop {
    t: T,
    polar: Fake,
    stats: MemoryStats,
    ann: String,
}

/// The cookie of a browser where that dev account is logged in.
fn cookie(t: &T, email: &str) -> String {
    let a = crate::auth::dev_account("X", email).unwrap();
    let now = t.clock.load(Ordering::SeqCst) / 1000;
    crate::auth::issue_session(t.relay.config(), &a, true, now).unwrap()
}

impl Shop {
    fn new(free: &[&str]) -> Shop {
        let mut t = T::with_plan(T0, free);
        let (polar, stats) = (Fake::new(&t.clock), MemoryStats::default());
        let mut c = t.relay.config().clone();
        c.billing = Some(BillingConfig {
            product: PRODUCT.into(),
            webhook_secret: SECRET.into(),
        });
        let now = t.clock.clone();
        t.relay = Relay::new(
            c,
            MemoryStorage::new(move || now.load(Ordering::SeqCst)),
            t.oidc.clone(),
            Box::new(FakeClock(t.clock.clone())),
            Box::new(Counter(AtomicU64::new(1))),
        )
        .with_payments(Box::new(polar.clone()))
        .with_stats(Box::new(stats.clone()));
        let ann = t.dev_token("ann@example.com");
        Shop { t, polar, stats, ann }
    }
    fn share(&self, n: u8) {
        self.t.claim_one(&self.ann, w(n));
        assert_eq!(self.t.place(&self.ann, w(n))["granted"], true, "{n}");
        let r = self.t.report(&self.ann, w(n), 1, &[BOB]);
        assert_eq!(T::json(&r)["sharing"], true, "{n}");
    }
    /// A click on the page.
    fn click(&self, path: &str, body: Value) -> Response {
        let r = Request::new("POST", path).json(&body);
        self.t
            .send(with_cookie(r, &cookie(&self.t, "ann@example.com"), PAGE))
    }
    fn ok(&self, path: &str, body: Value) -> Value {
        let r = self.click(path, body);
        assert_eq!(r.status, 200, "{path}: {}", r.text());
        T::json(&r)
    }
    /// Polar's word that something about the account changed.
    fn webhook(&self, sign_with: &str, account: &str) -> Response {
        let body =
            json!({ "type": "subscription.updated", "data": { "customer": { "external_id": account } } })
                .to_string();
        let at = (self.t.clock.load(Ordering::SeqCst) / 1000).to_string();
        let key = {
            use base64::prelude::BASE64_STANDARD;
            let k = BASE64_STANDARD
                .decode(sign_with.strip_prefix("whsec_").unwrap())
                .unwrap();
            BASE64_STANDARD.encode(crate::billing::hmac(
                &k,
                &[b"msg_1.", at.as_bytes(), b".", body.as_bytes()],
            ))
        };
        self.t.send(
            Request::new("POST", "/api/polar/webhook")
                .header("webhook-id", "msg_1")
                .header("webhook-timestamp", &at)
                .header("webhook-signature", &format!("v1,{key}"))
                .body(body),
        )
    }
    fn events(&self) -> Vec<&'static str> {
        self.stats
            .events()
            .into_iter()
            .filter(|e| e.kind == crate::stats::Kind::Plan)
            .map(|e| e.detail)
            .collect()
    }
    fn round(&self) -> crate::notices::Round {
        // As if an hour had gone by since the last one.
        block_on(self.t.relay.storage().delete("plan-log:cursor")).unwrap();
        self.next_round()
    }
    fn next_round(&self) -> crate::notices::Round {
        let cfg = self.t.relay.config().plan.clone().unwrap();
        let billing = Billing {
            api: &self.polar,
            product: PRODUCT,
        };
        let mailer = Mailer {
            api: &self.polar,
            from: "smurg <notice@smurg.test>".into(),
            reply_to: Some("hello@smurg.test".into()),
        };
        block_on(round(
            self.t.relay.storage(),
            &cfg,
            Some(&billing),
            Some(&mailer),
            PAGE,
            self.t.clock.load(Ordering::SeqCst),
            Most {
                accounts: 100,
                mails: 5,
                questions: 3,
            },
        ))
        .unwrap()
    }
    /// Keeps an address for Ann, as a login does.
    fn has_address(&self, language: &str) {
        let c = Contact {
            email: "ann@example.com".into(),
            name: "Ann".into(),
            language: language.into(),
            country: "TW".into(),
            since: "2027-01-01".into(),
        };
        block_on(crate::contacts::keep(self.t.relay.storage(), &contact_id(ANN), c)).unwrap();
    }
    /// The names of the mails so far.
    fn mails(&self) -> Vec<String> {
        let w = self.polar.0.lock().unwrap();
        let id = format!("{}/", plan_id(&user(ANN)));
        w.mails
            .iter()
            .map(|(k, _)| k.strip_prefix(&id).unwrap().to_string())
            .collect()
    }
}

fn id() -> String {
    plan_id(&user(ANN))
}

#[test]
fn from_the_trial_to_a_subscription() {
    let s = Shop::new(&[]);
    for n in 1..=3 {
        s.share(n);
    }
    let bob = s.t.dev_token("bob@example.com");
    let p = s.t.plan(&s.ann);
    assert_eq!((&p["state"], &p["can_pay"]), (&json!("trial"), &json!(true)));
    assert_eq!(p["shared"][0]["people"], 1);
    s.t.advance(TRIAL_MS);
    assert_eq!(s.t.enter(&bob, w(1)).unwrap_err().0, 403);
    let url = s.ok("/api/plan/checkout", json!({}));
    assert_eq!(url["url"], "https://pay.test/c");
    {
        let w = s.polar.0.lock().unwrap();
        assert_eq!(w.checkout["units"], 5);
        assert_eq!(w.checkout["external_customer_id"], id());
        assert_eq!(w.checkout["customer_email"], "ann@example.com");
        assert_eq!(w.checkout["success_url"], "https://web.test/?plan=paid");
    }
    // Nothing is given before the payment service says so.
    assert_eq!(s.ok("/api/plan/refresh", json!({}))["state"], "over");
    s.polar.pay(&id(), 5);
    let r = s.click("/api/plan/refresh", json!({}));
    assert_eq!(r.rooms, vec![w(1), w(2), w(3)], "the rooms learn it at once");
    let p = T::json(&r);
    assert_eq!((&p["state"], &p["places"]), (&json!("paid"), &json!(5)));
    assert_eq!(p["subscription"]["amount"], 2000);
    assert!(member(&s.t.enter(&bob, w(1))));
    // Not a second one.
    assert_eq!(s.click("/api/plan/checkout", json!({})).status, 409);
    assert_eq!(s.events(), ["trial", "checkout", "paid"]);
    assert_eq!(
        s.ok("/api/plan/portal", json!({}))["url"],
        "https://pay.test/portal?token=x"
    );
}

#[test]
fn only_a_page_pays_and_only_when_there_is_something_to_pay() {
    let s = Shop::new(&["dev:free@example.com"]);
    for p in ["checkout", "refresh", "places", "sharing", "cancel", "portal"] {
        let path = format!("/api/plan/{p}");
        let body = json!({ "places": 6, "from": 5, "workspace_id": w(1), "on": true, "cancel": true });
        let r = Request::new("POST", &path).json(&body);
        assert_eq!(
            s.t.send(bearer(r.clone(), &s.ann)).status,
            401,
            "{p}: a computer's login does not pay"
        );
        assert_eq!(
            s.t.send(with_cookie(r.clone(), &s.ann, PAGE)).status,
            401,
            "{p}: nor does it in the place of a browser's cookie"
        );
        let web = cookie(&s.t, "ann@example.com");
        assert_eq!(s.t.send(with_cookie(r, &web, "https://evil.test")).status, 401);
        assert_eq!(s.t.send(Request::new("GET", &path)).status, 405);
    }
    assert!(s.polar.0.lock().unwrap().seen.is_empty());
    let free = cookie(&s.t, "free@example.com");
    let post = |path: &str, body: Value| {
        s.t.send(with_cookie(Request::new("POST", path).json(&body), &free, PAGE))
    };
    assert_eq!(post("/api/plan/checkout", json!({})).status, 409);
    // Who paid before they were let off can still end it.
    s.polar.pay(&plan_id(&user("dev:free@example.com")), 5);
    assert_eq!(
        T::json(&post("/api/plan/refresh", json!({})))["subscription"]["places"],
        5
    );
    assert_eq!(post("/api/plan/portal", json!({})).status, 200);
    let p = T::json(&post("/api/plan/cancel", json!({ "cancel": true })));
    assert_eq!(
        (&p["state"], &p["subscription"]["cancelled"]),
        (&json!("free"), &json!(true))
    );
    // A relay without a payment service has none of it.
    let t = T::with_plan(T0, &[]);
    let ann = t.dev_token("ann@example.com");
    let r = Request::new("POST", "/api/plan/checkout").json(&json!({}));
    let web = cookie(&t, "ann@example.com");
    assert_eq!(t.send(with_cookie(r, &web, PAGE)).status, 404);
    assert_eq!(t.send(Request::new("POST", "/api/polar/webhook")).status, 404);
    assert_eq!(t.plan(&ann)["can_pay"], Value::Null);
}

#[test]
fn more_and_fewer_places() {
    let s = Shop::new(&[]);
    s.polar.pay(&id(), 5);
    s.ok("/api/plan/refresh", json!({}));
    for n in 1..=5 {
        s.share(n);
    }
    s.t.claim_one(&s.ann, w(6));
    assert_eq!(s.t.place(&s.ann, w(6))["reason"], "plan_full");
    // The card does not work: nothing changes.
    s.polar.0.lock().unwrap().card_works = false;
    assert_eq!(
        s.click("/api/plan/places", json!({ "places": 6, "from": 5 }))
            .status,
        402
    );
    assert_eq!(s.t.plan(&s.ann)["places"], 5);
    assert_eq!(s.t.place(&s.ann, w(6))["reason"], "plan_full");
    s.polar.0.lock().unwrap().card_works = true;
    let p = s.ok("/api/plan/places", json!({ "places": 6, "from": 5 }));
    assert_eq!(
        (&p["places"], &p["subscription"]["amount"]),
        (&json!(6), &json!(2500))
    );
    s.share(6);
    // The same click twice charges once.
    let before = s.polar.0.lock().unwrap().seen.len();
    let r = s.click("/api/plan/places", json!({ "places": 6, "from": 5 }));
    assert_eq!(r.status, 409, "the page showed 5");
    s.ok("/api/plan/places", json!({ "places": 6, "from": 6 }));
    let seen = s.polar.0.lock().unwrap().seen[before..].to_vec();
    assert!(seen.iter().all(|r| r.starts_with("GET")), "{seen:?}");
    // Fewer: from the next period on, and it can be taken back.
    let p = s.ok("/api/plan/places", json!({ "places": 5, "from": 6 }));
    assert_eq!(
        (&p["places"], &p["subscription"]["next_places"]),
        (&json!(6), &json!(5))
    );
    let p = s.ok("/api/plan/places", json!({ "places": 6, "from": 6 }));
    assert_eq!(p["subscription"]["next_places"], Value::Null);
    for bad in [4, 0, 101] {
        assert_eq!(
            s.click("/api/plan/places", json!({ "places": bad, "from": 6 }))
                .status,
            400
        );
    }
    assert_eq!(
        s.events(),
        ["paid", "trial", "more_places", "fewer_places", "more_places"]
    );
}

#[test]
fn cancel_and_take_it_back() {
    let s = Shop::new(&[]);
    s.polar.pay(&id(), 5);
    s.ok("/api/plan/refresh", json!({}));
    let p = s.ok("/api/plan/cancel", json!({ "cancel": true }));
    assert_eq!(
        (&p["state"], &p["subscription"]["cancelled"]),
        (&json!("paid"), &json!(true))
    );
    assert_eq!(
        s.click("/api/plan/places", json!({ "places": 7, "from": 5 }))
            .status,
        409
    );
    let p = s.ok("/api/plan/cancel", json!({ "cancel": false }));
    assert_eq!(p["subscription"]["cancelled"], Value::Null);
    assert_eq!(s.events(), ["paid", "cancelled", "resumed"]);
}

#[test]
fn a_webhook_only_makes_the_relay_ask() {
    let s = Shop::new(&[]);
    s.share(1);
    assert_eq!(s.webhook("whsec_b3RoZXI=", &id()).status, 403);
    assert!(s.polar.0.lock().unwrap().seen.is_empty());
    // It says something changed, but nothing did.
    assert_eq!(s.webhook(SECRET, &id()).status, 200);
    assert_eq!(s.t.plan(&s.ann)["state"], "trial");
    let sub = s.polar.pay(&id(), 5);
    s.polar.0.lock().unwrap().down = true;
    assert_eq!(s.webhook(SECRET, &id()).status, 503, "it has to say it again");
    s.polar.0.lock().unwrap().down = false;
    let r = s.webhook(SECRET, &id());
    assert_eq!((r.status, r.rooms), (200, vec![w(1)]));
    assert_eq!(s.webhook(SECRET, &id()).rooms, vec![], "twice changes nothing");
    assert_eq!(s.t.plan(&s.ann)["state"], "paid");
    // An account the relay does not know, or none.
    assert_eq!(s.webhook(SECRET, &"0".repeat(32)).status, 200);
    assert_eq!(s.webhook(SECRET, "nobody").status, 200);
    // An old answer that comes late.
    let new = s.t.relay.storage();
    let old = block_on(
        Billing {
            api: &s.polar,
            product: PRODUCT,
        }
        .current(&id()),
    )
    .unwrap();
    s.t.advance(1000);
    s.polar.set(&sub, json!({ "status": "canceled" }));
    s.webhook(SECRET, &id());
    assert_eq!(s.t.plan(&s.ann)["subscription"], Value::Null);
    block_on(plans::set_subscription(
        new,
        None,
        &id(),
        old,
        T0 + 2000,
        T0 + 2000,
    ))
    .unwrap();
    assert_eq!(s.t.plan(&s.ann)["subscription"], Value::Null);
    assert_eq!(s.events(), ["trial", "paid", "ended"]);
}

#[test]
fn an_answer_to_an_older_question_changes_nothing() {
    let s = Shop::new(&[]);
    s.share(1);
    let first = s.polar.pay(&id(), 5);
    s.webhook(SECRET, &id());
    let store = s.t.relay.storage();
    let said = |v, asked: u64| {
        block_on(plans::set_subscription(
            store,
            None,
            &id(),
            v,
            asked,
            s.polar.now(),
        ))
        .unwrap()
    };
    let now = || {
        let b = Billing {
            api: &s.polar,
            product: PRODUCT,
        };
        block_on(b.current(&id())).unwrap()
    };
    // She ends it and pays anew. A request that asked in between hears of the end, and writes it last.
    s.t.advance(1000);
    s.polar.set(&first, json!({ "status": "canceled" }));
    let (old, asked) = (now(), s.polar.now());
    s.t.advance(1000);
    s.polar.pay(&id(), 6);
    s.webhook(SECRET, &id());
    s.t.advance(1000);
    said(old, asked);
    said(None, asked);
    assert_eq!(s.t.plan(&s.ann)["places"], 6);
    // Even so, one that is over is asked about for some days: the news of a new start may be lost.
    s.t.advance(1000);
    said(None, s.polar.now());
    assert_eq!(s.t.plan(&s.ann)["subscription"], Value::Null);
    s.t.advance(NEWS_MS);
    s.round();
    assert_eq!(s.t.plan(&s.ann)["places"], 6);
}

#[test]
fn nobody_who_paid_is_shut_out_while_the_service_cannot_say() {
    let s = Shop::new(&[]);
    s.share(1);
    let sub = s.polar.pay(&id(), 5);
    s.webhook(SECRET, &id());
    s.t.advance(30 * DAY + 1);
    let ann = s.t.dev_token("ann@example.com");
    let s = Shop { ann, ..s };
    s.polar.0.lock().unwrap().down = true;
    let r = s.round();
    assert_eq!(r.problem.as_deref(), Some("Later(\"read: HTTP 503\")"));
    assert_eq!(r.events.iter().map(|e| e.detail).collect::<Vec<_>>(), ["unsaid"]);
    s.t.advance(5 * DAY);
    assert!(s.round().events.is_empty(), "said once");
    assert_eq!(s.t.plan(&s.ann)["state"], "paid");
    // It can say again, and there was no payment.
    s.polar.0.lock().unwrap().down = false;
    s.polar.set(&sub, json!({ "status": "canceled" }));
    s.t.advance(DAY);
    s.round();
    assert_eq!(s.t.plan(&s.ann)["state"], "over");
}

#[test]
fn the_list_is_gone_through_once_an_hour_and_what_is_urgent_at_once() {
    let s = Shop::new(&[]);
    s.has_address("en");
    s.t.advance(1);
    assert!(s.next_round().totals.is_some());
    s.t.advance(5 * 60_000);
    s.share(1);
    let r = s.next_round();
    assert_eq!((r.sent, r.totals), (1, None), "the trial started");
    assert_eq!(s.next_round(), crate::notices::Round::default());
    s.t.advance(60 * 60_000);
    assert_eq!(s.next_round().totals.unwrap().trial, 1);
}

#[test]
fn an_owner_whose_contact_is_not_kept_is_written_to_all_the_same() {
    let mut s = Shop::new(&[]);
    let mut c = s.t.relay.config().clone();
    c.contacts = Some(crate::contacts::ContactsConfig {
        privacy_url: "https://smurg.test/privacy/".into(),
        forget: vec![],
    });
    let now = s.t.clock.clone();
    s.t.relay = Relay::new(
        c,
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        s.t.oidc.clone(),
        Box::new(FakeClock(s.t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    );
    s.t.claim_one(&s.ann, w(1));
    s.t.report(&s.ann, w(1), 1, &[]);
    let r = |s: &Shop| block_on(plans::record(s.t.relay.storage(), &id())).unwrap();
    assert_eq!(r(&s).address, None, "she shares nothing");
    s.t.report(&s.ann, w(1), 2, &[BOB]);
    assert_eq!(r(&s).address.unwrap().email, "ann@example.com");
    assert_eq!(s.round().sent, 1);
    assert_eq!(
        s.polar.0.lock().unwrap().mails[0].1["to"],
        json!(["ann@example.com"])
    );
    // What is kept of her is deleted when she asks.
    let mut cfg = s.t.relay.config().plan.clone().unwrap();
    cfg.forget.insert(contact_id(ANN));
    let most = Most {
        accounts: 9,
        mails: 5,
        questions: 3,
    };
    s.t.advance(2 * 60 * 60_000);
    let store = s.t.relay.storage();
    block_on(round(store, &cfg, None, None, PAGE, s.polar.now(), most)).unwrap();
    assert_eq!(r(&s), plans::PlanRecord::default());
    assert_eq!(block_on(store.get(&format!("members:{}", w(1)))).unwrap(), None);
}

#[test]
fn a_mail_the_service_has_already_does_not_hold_up_the_others() {
    let s = Shop::new(&[]);
    s.has_address("en");
    s.share(1);
    s.polar.0.lock().unwrap().mail_status = 409;
    assert_eq!(s.round().problem, None);
    let r = block_on(plans::record(s.t.relay.storage(), &id())).unwrap();
    assert!(r.mailed.contains_key("trial-start"));
}

#[test]
fn a_charge_that_fails_and_works_in_the_end() {
    let s = Shop::new(&[]);
    s.has_address("zh-TW");
    let sub = s.polar.pay(&id(), 5);
    s.ok("/api/plan/refresh", json!({}));
    s.share(1);
    let bob = s.t.dev_token("bob@example.com");
    s.t.advance(30 * DAY);
    let since = s.polar.now();
    s.polar
        .set(&sub, json!({ "status": "past_due", "past_due_at": iso(since) }));
    s.webhook(SECRET, &id());
    let p = s.t.plan(&s.ann);
    assert_eq!(
        (&p["state"], &p["until"]),
        (&json!("past_due"), &json!(since + GRACE_MS))
    );
    let bob = {
        let _ = bob;
        s.t.dev_token("bob@example.com")
    };
    assert!(member(&s.t.enter(&bob, w(1))));
    s.round();
    assert_eq!(s.mails(), Vec::<String>::new(), "Polar writes first");
    s.t.advance(5 * DAY + 1);
    s.round();
    s.t.advance(2 * DAY);
    assert_eq!(s.t.enter(&bob, w(1)).unwrap_err().0, 403);
    s.round();
    s.round();
    assert_eq!(
        s.mails(),
        [format!("charge-soon-{since}"), format!("charge-stopped-{since}")]
    );
    // It worked, and the webhook was lost: the round asks.
    s.polar.set(
        &sub,
        json!({ "status": "active", "past_due_at": null, "current_period_end": iso(since + 30 * DAY) }),
    );
    s.t.advance(NEWS_MS);
    let r = s.round();
    assert_eq!(r.rooms, vec![w(1)]);
    assert!(member(&s.t.enter(&bob, w(1))));
    assert_eq!(r.totals.unwrap().paying, 1);
    assert_eq!(r.totals.unwrap().cents, 2000);
}

#[test]
fn stop_sharing_one_for_another() {
    let s = Shop::new(&[]);
    for n in 1..=3 {
        s.share(n);
    }
    s.t.claim_one(&s.ann, w(4));
    let bob = s.t.dev_token("bob@example.com");
    assert_eq!(s.t.place(&s.ann, w(4))["reason"], "trial_full");
    let share = |n: u8, on: bool| s.click("/api/plan/sharing", json!({ "workspace_id": w(n), "on": on }));
    let r = share(1, false);
    assert_eq!(T::json(&r)["granted"], true);
    assert!(r.rooms.contains(&w(1)));
    assert_eq!(s.t.plan(&s.ann)["shared"][0]["off"], true);
    assert_eq!(s.t.enter(&bob, w(1)).unwrap_err().0, 403);
    s.share(4);
    let r = share(1, true);
    assert_eq!(T::json(&r), json!({ "granted": false, "reason": "trial_full" }));
    share(2, false);
    assert_eq!(T::json(&share(1, true))["granted"], true);
    assert!(member(&s.t.enter(&bob, w(1))));
    // While nothing may be shared it chooses what goes on later.
    s.t.advance(TRIAL_MS);
    assert_eq!(T::json(&share(2, true))["granted"], true);
    assert_eq!(T::json(&share(9, true))["granted"], true, "none of hers: nothing");
    assert_eq!(s.t.plan(&s.ann)["shared"].as_array().unwrap().len(), 4);
}

#[test]
fn the_mails_of_a_trial() {
    let s = Shop::new(&[]);
    s.share(1);
    s.round();
    assert_eq!(s.mails(), Vec::<String>::new(), "no address is kept");
    s.has_address("zh-TW");
    let r = s.round();
    assert_eq!((r.sent, r.totals.unwrap().trial), (1, 1));
    s.round();
    for days in [3, 1, 1, 1, 1] {
        s.t.advance(days * DAY);
        s.round();
        s.round();
    }
    s.t.advance(10 * DAY);
    s.round();
    assert_eq!(s.mails(), ["trial-start", "trial-3", "trial-1", "trial-over"]);
    let w = s.polar.0.lock().unwrap();
    let m = &w.mails[1].1;
    assert_eq!(m["to"], json!(["ann@example.com"]));
    assert_eq!(m["reply_to"], "hello@smurg.test");
    assert_eq!(m["subject"], "smurg 試用剩 3 天");
    assert!(m["html"].as_str().unwrap().contains("https://web.test/?plan"));
    assert!(m["text"].as_str().unwrap().contains("US$20"));
}

#[test]
fn no_mail_to_whoever_paid_and_none_is_lost_while_the_service_is_down() {
    let s = Shop::new(&[]);
    s.has_address("en");
    s.share(1);
    s.polar.0.lock().unwrap().mail_status = 503;
    let r = s.round();
    assert_eq!((r.sent, r.problem.is_some()), (0, true));
    s.polar.0.lock().unwrap().mail_status = 200;
    assert_eq!(s.round().sent, 1);
    s.t.advance(5 * DAY);
    s.polar.pay(&id(), 5);
    s.webhook(SECRET, &id());
    s.t.advance(DAY + DAY / 2);
    s.round();
    s.t.advance(DAY);
    s.round();
    assert_eq!(s.mails(), ["trial-start"]);
    // Cancelled: three days before the end, not earlier.
    let ann = s.t.dev_token("ann@example.com");
    let s = Shop { ann, ..s };
    s.ok("/api/plan/cancel", json!({ "cancel": true }));
    s.t.advance(20 * DAY);
    s.round();
    assert_eq!(s.mails().len(), 1);
    s.t.advance(6 * DAY);
    s.round();
    assert!(s.mails()[1].starts_with("ends-"), "{:?}", s.mails());
    // A mail that is refused for good is not tried for ever.
    s.polar.0.lock().unwrap().mail_status = 422;
    let r = block_on(plans::record(s.t.relay.storage(), &id())).unwrap();
    assert_eq!(r.mailed.len(), 2);
}

#[test]
fn whoever_is_refunded_during_the_trial_hears_that_it_ends() {
    let s = Shop::new(&[]);
    s.has_address("en");
    s.share(1);
    let sub = s.polar.pay(&id(), 5);
    s.webhook(SECRET, &id());
    s.t.advance(DAY);
    s.polar.set(&sub, json!({ "status": "canceled" }));
    s.webhook(SECRET, &id());
    assert_eq!(s.t.plan(&s.ann)["state"], "trial");
    s.t.advance(6 * DAY + 1);
    s.round();
    assert_eq!(s.mails(), ["trial-over"]);
}

#[test]
fn somebody_waits() {
    let s = Shop::new(&[]);
    s.has_address("en");
    for n in 1..=3 {
        s.share(n);
    }
    s.round();
    s.t.claim_one(&s.ann, w(4));
    s.t.place(&s.ann, w(4));
    s.round();
    s.t.advance(60_000);
    s.t.place(&s.ann, w(4));
    s.round();
    let names = s.mails();
    assert_eq!(names.len(), 2, "one a day: {names:?}");
    assert!(names[1].starts_with("waiting-"));
    // She made room before the mail went out.
    s.t.advance(DAY);
    s.t.place(&s.ann, w(4));
    s.click("/api/plan/sharing", json!({ "workspace_id": w(1), "on": false }));
    s.round();
    assert_eq!(s.mails().len(), 2);
}

#[test]
fn a_free_account_gets_no_mail_and_counts_for_nothing() {
    let s = Shop::new(&[ANN]);
    s.has_address("en");
    for n in 1..=5 {
        s.share(n);
    }
    for _ in 0..10 {
        let r = s.round();
        assert_eq!((r.sent, r.totals.unwrap().trial, r.events), (0, 0, vec![]));
        s.t.advance(DAY);
    }
    assert!(s.events().is_empty());
}

#[test]
fn workspaces_from_before_the_plan_start_their_trial_with_it() {
    let mut s = Shop::new(&[]);
    let mut c = s.t.relay.config().clone();
    c.plan.as_mut().unwrap().starts_at = T0 + 3 * DAY;
    let now = s.t.clock.clone();
    s.t.relay = Relay::new(
        c,
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        s.t.oidc.clone(),
        Box::new(FakeClock(s.t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    )
    .with_stats(Box::new(s.stats.clone()));
    s.has_address("en");
    s.share(1);
    assert_eq!(
        s.round(),
        crate::notices::Round::default(),
        "nothing before it starts"
    );
    s.t.advance(3 * DAY);
    let r = s.round();
    assert_eq!(r.sent, 1);
    let kinds: Vec<_> = r.events.iter().map(|e| (e.kind.name(), e.detail)).collect();
    assert_eq!(kinds, [("plan", "trial"), ("mail", "plan_started")]);
}

/// Every mail in both languages, to read them: `cargo test -p smurg-relay-core print_the_mails -- --nocapture`.
#[test]
fn print_the_mails() {
    let s = Shop::new(&[]);
    s.share(1);
    let cfg = s.t.relay.config().plan.clone().unwrap();
    let r = block_on(plans::record(s.t.relay.storage(), &id())).unwrap();
    let first = due(&r, &cfg, false, T0);
    assert!(matches!(first[0].1, Notice::TrialStarted { end } if end == T0 + TRIAL_MS));
    let end = T0 + TRIAL_MS;
    for n in [
        Notice::TrialStarted { end },
        Notice::PlanStarted { end, shared: 2 },
        Notice::TrialSoon {
            days: 3,
            end,
            shared: 2,
        },
        Notice::TrialSoon {
            days: 1,
            end,
            shared: 1,
        },
        Notice::TrialOver { shared: 2 },
        Notice::Waiting {
            state: smurg_proto::relay::PlanState::Trial,
        },
        Notice::Waiting {
            state: smurg_proto::relay::PlanState::Paid,
        },
        Notice::ChargeFailed { end },
        Notice::ChargeStopped,
        Notice::EndsSoon { end, shared: 2 },
    ] {
        for zh in [true, false] {
            let l = crate::notices::letter(n, zh);
            println!("# {}\n{}\n[{}]\n", l.subject, l.lines.join("\n"), l.button);
            assert!(!l.lines.join("").contains("  "), "{n:?}");
        }
    }
}
