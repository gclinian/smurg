//! The email addresses of the people who use the relay, so that its maintainer can write to them
//! (the privacy policy of the shared relay says what is kept and why).
//!
//! Off unless [`crate::RelayConfig::contacts`] is set, which needs the address of a privacy policy. An
//! address is kept only from a login whose page said so ([`crate::auth::OAuthTx::notice`]), never from
//! an older login and never from a computer's.
//!
//! The relay keeps one [`Contact`] per account and an append-only log of the ones that changed. The
//! shell calls [`sync`] now and then: it hands the changed ones to the mailing service (Resend), where
//! the maintainer reads the list and writes to it. While no service is set up the log only grows, and
//! the first sync takes everybody. Whether somebody unsubscribed is known to the service alone: nothing
//! here ever sends that field for a contact the service has.

use crate::http::percent_encode;
use crate::platform::{MaybeSend, MaybeSync, OutboundResponse, Storage, StorageError};
use crate::stats::subject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::future::Future;

/// How a relay keeps contacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactsConfig {
    /// The privacy policy that the login page links to.
    pub privacy_url: String,
    /// Accounts ([`contact_id`]) whose contact is deleted, and not kept again while they are listed.
    pub forget: Vec<String>,
}

/// One person the relay may write to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    /// The verified email address of the login.
    pub email: String,
    /// The name of the login.
    pub name: String,
    /// The language to write in: `en` or `zh-TW`.
    pub language: String,
    /// The country of the login (two capital letters), or empty.
    pub country: String,
    /// The day the address was first kept, `YYYY-MM-DD`.
    pub since: String,
}

/// The id of an account's contact: a hash, and another one than the statistics use, so that the two
/// cannot be joined.
pub fn contact_id(user: &str) -> String {
    subject("contact", user)
}

fn contact_key(id: &str) -> String {
    format!("contact:{id}")
}

/// What the mailing service was last given of a contact.
fn synced_key(id: &str) -> String {
    format!("contact-synced:{id}")
}

fn log_key(n: u64) -> String {
    format!("contact-log:{n}")
}

const LOG_COUNT: &str = "contact-log:count";
const LOG_CURSOR: &str = "contact-log:cursor";
/// An entry that is counted but not there yet is waited for this long.
const GAP_MS: u64 = 10 * 60 * 1000;

/// The language to write to somebody whose browser sent this `Accept-Language`.
pub fn language_of(accept_language: Option<&str>) -> &'static str {
    let first = accept_language
        .unwrap_or("")
        .split(',')
        .next()
        .unwrap_or("")
        .trim();
    if first.to_ascii_lowercase().starts_with("zh") {
        "zh-TW"
    } else {
        "en"
    }
}

/// The two capital letters of a country, or empty (also for Cloudflare's "unknown" and Tor).
pub fn country_of(raw: Option<&str>) -> String {
    let c = raw.unwrap_or("").trim();
    if c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()) && c != "XX" {
        c.to_string()
    } else {
        String::new()
    }
}

/// The European Economic Area, the United Kingdom and Switzerland.
const ASK_FIRST: &[&str] = &[
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV", "LT",
    "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "IS", "LI", "NO", "GB", "CH",
];

/// Whether a new contact is put into the segment that gets product news. Not where the law may want a
/// yes first, and not where the country is unknown. Mail about the account itself does not ask this.
pub fn gets_news(country: &str) -> bool {
    !country.is_empty() && !ASK_FIRST.contains(&country)
}

async fn read<S: Storage, T: serde::de::DeserializeOwned>(
    s: &S,
    key: &str,
) -> Result<Option<T>, StorageError> {
    Ok(s.get(key).await?.and_then(|v| serde_json::from_str(&v).ok()))
}

async fn write<S: Storage, T: Serialize>(s: &S, key: &str, v: &T) -> Result<(), StorageError> {
    let v = serde_json::to_string(v).map_err(|_| StorageError("cannot encode a contact".into()))?;
    s.put(key, v, None).await
}

/// Keeps the contact of a login (`c.since` is today; an earlier one stays) and logs it for the next
/// [`sync`], unless the mailing service has exactly this already.
pub async fn keep<S: Storage>(storage: &S, id: &str, mut c: Contact) -> Result<(), StorageError> {
    let old: Option<Contact> = read(storage, &contact_key(id)).await?;
    if let Some(old) = &old {
        c.since.clone_from(&old.since);
        if c.country.is_empty() {
            c.country.clone_from(&old.country);
        }
    }
    let synced: Option<Contact> = read(storage, &synced_key(id)).await?;
    if synced.as_ref() == Some(&c) && old.as_ref() == Some(&c) {
        return Ok(());
    }
    write(storage, &contact_key(id), &c).await?;
    let n = storage.add(LOG_COUNT, 1).await?;
    write(storage, &log_key(n), &id).await
}

/// The mailing service's API (Resend), as the shell reaches it.
pub trait MailService: MaybeSync {
    /// Sends one request: `path` is below the service's origin and already encoded. `Err` when no answer
    /// came. A shell adds the key and never logs the request: it holds a person's address.
    fn request(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
    ) -> impl Future<Output = Result<OutboundResponse, String>> + MaybeSend;
}

/// What a [`sync`] did. Holds no address, so a shell may log it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Synced {
    /// Contacts given to the service.
    pub sent: u32,
    /// Contacts the service will never take (their status is in `problem`).
    pub refused: u32,
    /// Why the sync stopped early, or the last refusal.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Cursor {
    done: u64,
    #[serde(default)]
    gap_since: Option<u64>,
}

enum Fault {
    /// Try again at the next sync.
    Later(String),
    /// The service does not want this contact.
    Refused(String),
}

fn check(what: &str, r: Result<OutboundResponse, String>) -> Result<OutboundResponse, Fault> {
    let r = r.map_err(|_| Fault::Later(format!("{what}: no answer")))?;
    match r.status {
        200..=299 | 404 => Ok(r),
        // A bad key, a limit or a fault of the service: nothing is wrong with the contact.
        401 | 403 | 408 | 429 | 500..=599 => Err(Fault::Later(format!("{what}: HTTP {}", r.status))),
        s => Err(Fault::Refused(format!("{what}: HTTP {s}"))),
    }
}

fn contact_path(email: &str) -> String {
    format!("/contacts/{}", percent_encode(email))
}

async fn push<M: MailService>(
    mail: &M,
    id: &str,
    c: &Contact,
    before: Option<&Contact>,
    news_segment: Option<&str>,
) -> Result<(), Fault> {
    let moved = before.map(|b| b.email.as_str()).filter(|e| *e != c.email);
    // Somebody who unsubscribed stays so under a new address.
    let mut unsubscribed = false;
    if let Some(old) = moved {
        let r = check("read", mail.request("GET", contact_path(old), None).await)?;
        unsubscribed = serde_json::from_slice::<Value>(&r.body)
            .ok()
            .and_then(|v| v.get("unsubscribed").and_then(Value::as_bool))
            .unwrap_or(false);
    }
    let mut body = json!({
        "first_name": c.name,
        "properties": {
            "account": id, "language": c.language, "country": c.country, "since": c.since,
        },
    });
    if unsubscribed {
        body["unsubscribed"] = json!(true);
    }
    let r = check(
        "update",
        mail.request("PATCH", contact_path(&c.email), Some(body.clone()))
            .await,
    )?;
    if r.status == 404 {
        body["email"] = json!(c.email);
        if let Some(s) = news_segment.filter(|_| gets_news(&c.country)) {
            body["segments"] = json!([{ "id": s }]);
        }
        let r = check(
            "create",
            mail.request("POST", "/contacts".into(), Some(body)).await,
        )?;
        if r.status == 404 {
            return Err(Fault::Later("create: HTTP 404".into()));
        }
    }
    if let Some(old) = moved {
        check("delete", mail.request("DELETE", contact_path(old), None).await)?;
    }
    Ok(())
}

/// Hands at most `max` changed contacts to the mailing service, in the order they changed, and
/// remembers how far it came. Two syncs at once only do the same work twice.
pub async fn sync<S: Storage, M: MailService>(
    storage: &S,
    mail: &M,
    news_segment: Option<&str>,
    now_ms: u64,
    max: u64,
) -> Result<Synced, StorageError> {
    let mut out = Synced::default();
    let count: u64 = read(storage, LOG_COUNT).await?.unwrap_or(0);
    let start: Cursor = read(storage, LOG_CURSOR).await?.unwrap_or_default();
    let mut at = start;
    while at.done < count && at.done - start.done < max {
        let n = at.done + 1;
        let Some(id) = read::<S, String>(storage, &log_key(n)).await? else {
            // Counted, but not written (yet): a login is at it right now, or it failed there.
            match at.gap_since {
                Some(t) if now_ms.saturating_sub(t) >= GAP_MS => {}
                Some(_) => break,
                None => {
                    at.gap_since = Some(now_ms);
                    write(storage, LOG_CURSOR, &at).await?;
                    break;
                }
            }
            at = Cursor {
                done: n,
                gap_since: None,
            };
            write(storage, LOG_CURSOR, &at).await?;
            continue;
        };
        let c: Option<Contact> = read(storage, &contact_key(&id)).await?;
        let before: Option<Contact> = read(storage, &synced_key(&id)).await?;
        if let Some(c) = c.filter(|c| before.as_ref() != Some(c)) {
            match push(mail, &id, &c, before.as_ref(), news_segment).await {
                Ok(()) => {
                    write(storage, &synced_key(&id), &c).await?;
                    out.sent += 1;
                }
                Err(Fault::Refused(why)) => {
                    out.refused += 1;
                    out.problem = Some(why);
                }
                Err(Fault::Later(why)) => {
                    out.problem = Some(why);
                    break;
                }
            }
        }
        at = Cursor {
            done: n,
            gap_since: None,
        };
        write(storage, LOG_CURSOR, &at).await?;
    }
    Ok(out)
}

/// Deletes the contacts of `ids` at the mailing service (when there is one) and then here. An address
/// the service still has stays here too, for the next try.
pub async fn forget<S: Storage, M: MailService>(
    storage: &S,
    mail: Option<&M>,
    ids: &[String],
) -> Result<Synced, StorageError> {
    let mut out = Synced::default();
    for id in ids {
        let c: Option<Contact> = read(storage, &contact_key(id)).await?;
        let before: Option<Contact> = read(storage, &synced_key(id)).await?;
        if let Some(b) = &before {
            let Some(mail) = mail else {
                out.problem = Some("delete: no mailing service".into());
                continue;
            };
            let mut addresses = vec![b.email.as_str()];
            addresses.extend(c.as_ref().map(|c| c.email.as_str()).filter(|e| *e != b.email));
            let mut gone = true;
            for a in addresses {
                if let Err(Fault::Later(why) | Fault::Refused(why)) =
                    check("delete", mail.request("DELETE", contact_path(a), None).await)
                {
                    out.problem = Some(why);
                    gone = false;
                }
            }
            if !gone {
                continue;
            }
        }
        if c.is_some() || before.is_some() {
            storage.delete(&contact_key(id)).await?;
            storage.delete(&synced_key(id)).await?;
            out.sent += 1;
        }
    }
    Ok(out)
}
