//! The payment service of a relay with a [`crate::plan`]: Polar (<https://polar.sh>), which is the
//! seller, takes the card and the taxes, and says what an account has paid for.
//!
//! The relay never sees a card. It gives Polar the account's [`crate::plan::plan_id`] and, to fill in the
//! form, its email address. What counts is always Polar's answer to [`Billing::current`]: a webhook only
//! says that it is time to ask, so one that comes twice, late or in the wrong order does no harm.

use crate::plan::{Subscription, SubscriptionStatus};
use crate::platform::{JsonApi, OutboundResponse};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use smurg_proto::relay::price;
use subtle::ConstantTimeEq;

/// How a relay takes payments. The access token is the shell's ([`JsonApi`]).
#[derive(Clone, PartialEq, Eq)]
pub struct BillingConfig {
    /// The id of the product: US$20 a month and a number of units, the first five of them free.
    pub product: String,
    /// The secret of the webhook.
    pub webhook_secret: String,
}

impl std::fmt::Debug for BillingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BillingConfig")
            .field("product", &self.product)
            .field("webhook_secret", &"<redacted>")
            .finish()
    }
}

/// The most places one can buy on the page.
pub const MAX_PLACES: u32 = 100;
/// The largest webhook body that is read.
pub const MAX_WEBHOOK_BYTES: usize = 512 * 1024;
/// How old, or how far ahead, a webhook may be.
const WEBHOOK_AGE_SECS: u64 = 5 * 60;

/// Why the payment service did not do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// It does not answer, or not now.
    Later(String),
    /// The card was not charged. Nothing changed.
    Payment,
    /// It does not want to.
    Refused(String),
}

/// The payment service, for one product.
pub struct Billing<'a> {
    /// Its API.
    pub api: &'a dyn JsonApi,
    /// The product's id.
    pub product: &'a str,
}

fn check(what: &str, r: Result<OutboundResponse, String>) -> Result<Value, Fault> {
    let r = r.map_err(|_| Fault::Later(format!("{what}: no answer")))?;
    match r.status {
        200..=299 => serde_json::from_slice(&r.body)
            .map_err(|_| Fault::Later(format!("{what}: an answer that cannot be read"))),
        402 => Err(Fault::Payment),
        // A bad key is the relay's fault, not the person's.
        401 | 408 | 409 | 429 | 500..=599 => Err(Fault::Later(format!("{what}: HTTP {}", r.status))),
        s => Err(Fault::Refused(format!("{what}: HTTP {s}"))),
    }
}

/// Whether `id` can be put into a path or query as it is.
fn plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Billing<'_> {
    async fn patch(&self, what: &str, id: &str, body: Value) -> Result<Subscription, Fault> {
        if !plain(id) {
            return Err(Fault::Refused(format!("{what}: a strange id")));
        }
        let path = format!("/v1/subscriptions/{id}");
        let v = check(what, self.api.request("PATCH", path, Some(body), None).await)?;
        parse(&v).ok_or_else(|| Fault::Later(format!("{what}: an answer that cannot be read")))
    }

    /// What the account has now: the running subscription, else the last one, or `None`.
    pub async fn current(&self, account: &str) -> Result<Option<Subscription>, Fault> {
        if !plain(account) || !plain(self.product) {
            return Err(Fault::Refused("read: a strange id".into()));
        }
        let path = format!(
            "/v1/subscriptions/?external_customer_id={account}&product_id={}&limit=100",
            self.product
        );
        let v = check("read", self.api.request("GET", path, None, None).await)?;
        let items = v
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| Fault::Later("read: an answer that cannot be read".into()))?;
        let mut all = Vec::new();
        for i in items {
            // Never paid: it is nothing yet.
            if matches!(i["status"].as_str(), Some("incomplete" | "incomplete_expired")) {
                continue;
            }
            all.push(parse(i).ok_or_else(|| Fault::Later("read: an answer that cannot be read".into()))?);
        }
        let rank = |s: &Subscription| match s.status {
            SubscriptionStatus::Active => 2,
            SubscriptionStatus::PastDue => 1,
            SubscriptionStatus::Ended => 0,
        };
        Ok(all.into_iter().max_by_key(|s| (rank(s), s.places, s.period_end)))
    }

    /// A page where the account can subscribe to `places` shared workspaces. `back` is the page's
    /// address with where to go afterwards.
    pub async fn checkout(
        &self,
        account: &str,
        email: &str,
        places: u32,
        paid: &str,
        back: &str,
    ) -> Result<String, Fault> {
        let mut body = json!({
            "products": [self.product],
            "units": places,
            "min_units": price::INCLUDED,
            "max_units": MAX_PLACES,
            "external_customer_id": account,
            "success_url": paid,
            "return_url": back,
            "allow_discount_codes": false,
        });
        if !email.is_empty() {
            body["customer_email"] = json!(email);
        }
        let mut r = self
            .api
            .request("POST", "/v1/checkouts/".into(), Some(body.clone()), None)
            .await;
        // An address it does not take: the person types one.
        if r.as_ref().is_ok_and(|r| r.status == 422) && !email.is_empty() {
            body.as_object_mut().map(|b| b.remove("customer_email"));
            r = self
                .api
                .request("POST", "/v1/checkouts/".into(), Some(body), None)
                .await;
        }
        address("checkout", &check("checkout", r)?, "url")
    }

    /// Pays for `places` from now on (charged at once for the rest of the period), or for fewer from the
    /// next period on. The same number takes back a change that has not come yet.
    pub async fn set_places(&self, now: &Subscription, places: u32) -> Result<Subscription, Fault> {
        let how = if places < now.places {
            "next_period"
        } else {
            "invoice"
        };
        self.patch(
            "places",
            &now.id,
            json!({ "units": places, "proration_behavior": how }),
        )
        .await
    }

    /// Ends the subscription with its period, or not after all.
    pub async fn set_cancelled(&self, now: &Subscription, cancel: bool) -> Result<Subscription, Fault> {
        self.patch("cancel", &now.id, json!({ "cancel_at_period_end": cancel }))
            .await
    }

    /// The account's page there: its bills, its card.
    pub async fn portal(&self, account: &str, back: &str) -> Result<String, Fault> {
        let body = json!({ "external_customer_id": account, "return_url": back });
        let r = self
            .api
            .request("POST", "/v1/customer-sessions/".into(), Some(body), None)
            .await;
        address("portal", &check("portal", r)?, "customer_portal_url")
    }
}

fn address(what: &str, v: &Value, field: &str) -> Result<String, Fault> {
    v[field]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .map(str::to_string)
        .ok_or_else(|| Fault::Later(format!("{what}: an answer without an address")))
}

/// A subscription as Polar writes it.
fn parse(v: &Value) -> Option<Subscription> {
    let time = |k: &str| v[k].as_str().and_then(ms_of);
    let number = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
    let status = match v["status"].as_str()? {
        "active" | "trialing" => SubscriptionStatus::Active,
        "past_due" => SubscriptionStatus::PastDue,
        _ => SubscriptionStatus::Ended,
    };
    let places = number(&v["units"]).unwrap_or(price::INCLUDED);
    Some(Subscription {
        id: v["id"].as_str().filter(|i| plain(i))?.to_string(),
        status,
        places,
        period_start: time("current_period_start")?,
        period_end: time("current_period_end")?,
        past_due_since: time("past_due_at"),
        amount: number(&v["amount"])?,
        cancelled: v["cancel_at_period_end"].as_bool().unwrap_or(false),
        next_places: number(&v["pending_update"]["units"]).filter(|n| *n != places),
        modified: time("modified_at").or_else(|| time("created_at")).unwrap_or(0),
        checked: 0,
        unsaid_since: None,
    })
}

/// The milliseconds since the epoch of a UTC time like `2026-12-27T08:35:11.690977Z`.
pub fn ms_of(t: &str) -> Option<u64> {
    let t = t.strip_suffix('Z').or_else(|| t.strip_suffix("+00:00"))?;
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut h = hms.split(':').map(|n| n.parse::<i64>().ok());
    let (h, min, s) = (h.next()??, h.next()??, h.next()??);
    if !(1970..10_000).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    if !(0..24).contains(&h) || !(0..60).contains(&min) || !(0..=60).contains(&s) {
        return None;
    }
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    // A civil date to the days since 1970-01-01 (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + h) * 60 + min) * 60_000 + s * 1000 + ms).ok()
}

/// HMAC-SHA256 (RFC 2104).
pub(crate) fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for p in parts {
        inner.update(p);
    }
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// Whether a webhook is Polar's (<https://www.standardwebhooks.com>): the signature is right and it is
/// not old. A secret is used both decoded, as the standard says, and as it is written, as Polar's older
/// ones are.
pub fn webhook_is_genuine(
    secret: &str,
    id: &str,
    timestamp: &str,
    signature: &str,
    body: &[u8],
    now_secs: u64,
) -> bool {
    let secret = secret.trim();
    let Ok(at) = timestamp.parse::<u64>() else {
        return false;
    };
    if secret.is_empty() || at.abs_diff(now_secs) > WEBHOOK_AGE_SECS {
        return false;
    }
    let mut keys = vec![secret.as_bytes().to_vec()];
    if let Ok(k) = BASE64_STANDARD.decode(secret.strip_prefix("whsec_").unwrap_or(secret))
        && !k.is_empty()
    {
        keys.push(k);
    }
    let mut ok = false;
    for k in &keys {
        let want = hmac(k, &[id.as_bytes(), b".", timestamp.as_bytes(), b".", body]);
        for s in signature.split(' ').filter_map(|s| s.strip_prefix("v1,")) {
            if let Ok(got) = BASE64_STANDARD.decode(s) {
                ok |= bool::from(got.as_slice().ct_eq(&want));
            }
        }
    }
    ok
}

/// The account ([`crate::plan::plan_id`]) a webhook is about.
pub fn webhook_account(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let d = &v["data"];
    let id = d["customer"]["external_id"]
        .as_str()
        .or_else(|| d["external_id"].as_str())?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(ms_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(ms_of("2024-02-29T12:00:00.5Z"), Some(1_709_208_000_500));
        assert_eq!(ms_of("2026-12-22T00:00:00.000999+00:00"), Some(1_797_897_600_000));
        assert_eq!(ms_of("2027-01-01T00:00:01Z"), Some(1_798_761_601_000));
        for bad in [
            "",
            "2027-01-01",
            "2027-13-01T00:00:00Z",
            "2027-01-01T00:00:00",
            "2027-01-01T00:00:00.é1Z",
        ] {
            assert_eq!(ms_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn hmac_like_rfc_4231() {
        let h = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(
            hex::encode(h),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let h = hmac(
            &[0xaa; 131],
            &[b"Test Using Larger Than Block-Size Key - Hash Key First"],
        );
        assert_eq!(
            hex::encode(h),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn webhooks_with_both_kinds_of_key() {
        let secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
        let body = br#"{"test": 2432232314}"#;
        // The example of the standard's own libraries.
        let sig = "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=";
        let id = "msg_p5jXN8AQM9LWM0D4loKWxJek";
        let ask = |sig: &str, body: &[u8], now| webhook_is_genuine(secret, id, "1614265330", sig, body, now);
        assert!(ask(sig, body, 1_614_265_330));
        assert!(ask(&format!("v1,AAAA {sig}"), body, 1_614_265_330 + 300));
        assert!(!ask(sig, body, 1_614_265_330 + 301));
        assert!(!ask(sig, br#"{"test": 2432232315}"#, 1_614_265_330));
        assert!(!ask("", body, 1_614_265_330));
        let raw = hmac(secret.as_bytes(), &[id.as_bytes(), b".1614265330.", body]);
        assert!(ask(
            &format!("v1,{}", BASE64_STANDARD.encode(raw)),
            body,
            1_614_265_330
        ));
        assert!(!webhook_is_genuine(
            "",
            id,
            "1614265330",
            sig,
            body,
            1_614_265_330
        ));
    }

    #[test]
    fn a_subscription_as_polar_writes_it() {
        let v = json!({
            "id": "b7ca87ea-7221-483c-9814-443b1744b1af", "status": "active", "amount": 3000, "units": 7,
            "current_period_start": "2026-12-27T08:35:11.690977Z",
            "current_period_end": "2027-01-27T08:35:11.690977Z",
            "created_at": "2026-12-27T08:35:12.401798Z", "modified_at": null, "past_due_at": null,
            "cancel_at_period_end": false, "pending_update": {"units": 5, "product_id": null},
        });
        let s = parse(&v).unwrap();
        assert_eq!((s.places, s.next_places, s.amount), (7, Some(5), 3000));
        assert!(s.modified > s.period_start);
        for (status, want) in [
            ("past_due", SubscriptionStatus::PastDue),
            ("unpaid", SubscriptionStatus::Ended),
            ("canceled", SubscriptionStatus::Ended),
            ("something new", SubscriptionStatus::Ended),
        ] {
            let mut v = v.clone();
            v["status"] = json!(status);
            assert_eq!(parse(&v).unwrap().status, want);
        }
    }
}
