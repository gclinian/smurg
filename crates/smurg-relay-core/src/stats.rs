//! What the relay counts for the maintainer's statistics: how many accounts there are, how many are
//! active, and how much of the relay's own routes they use (docs/STATISTICS.md, and the privacy
//! policy of the shared relay, which lists every field below).
//!
//! An [`Event`] never holds a name, an email, an address, or an id in the clear: an account, a
//! workspace and a computer appear only as a hash ([`subject`]). Nothing a workspace's members send
//! each other is counted, because the relay cannot read it.
//!
//! A relay counts only when its shell gave it a sink ([`crate::Relay::with_stats`]). Without one it
//! records nothing and stores nothing for this.

use crate::platform::{MaybeSend, MaybeSync};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

/// The storage key of the day an account was first seen: `account:<hash>`.
pub fn account_key(account_hash: &str) -> String {
    format!("account:{account_hash}")
}

/// The storage key of the number of accounts this relay has seen.
pub const ACCOUNTS_KEY: &str = "stats:accounts";

/// The hash an account (`kind` "account"), a workspace ("workspace") or a computer ("machine")
/// appears as: 32 hex characters, the same for the same id, and different between kinds.
pub fn subject(kind: &str, id: &str) -> String {
    let h = Sha256::digest(format!("smurg-stats:{kind}:{id}").as_bytes());
    hex::encode(&h[..16])
}

/// The version in a `User-Agent: smurg/<version>` header (the daemon and the command send it), or
/// the empty string. Only digits and dots pass, at most 16 characters.
pub fn client_version(user_agent: Option<&str>) -> String {
    let Some(v) = user_agent.and_then(|u| u.strip_prefix("smurg/")) else {
        return String::new();
    };
    let v: &str = v.split([' ', ';', '(']).next().unwrap_or("");
    if v.is_empty() || v.len() > 16 || !v.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return String::new();
    }
    v.to_string()
}

/// The UTC day of a time in milliseconds since the epoch, as `YYYY-MM-DD`.
pub fn day_of(ms: u64) -> String {
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = i64::try_from(ms / 86_400_000).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A person logged in in a browser (Google, or the dev login of a local relay).
    Login,
    /// A computer finished its login (the device code was confirmed and handed out).
    Device,
    /// A computer or a browser page passed the checks of a room socket.
    Connect,
    /// A workspace was created (its id was claimed).
    Workspace,
    /// A code for a workspace was made.
    Code,
    /// Somebody typed a code (or a workspace id) on the page and it named a workspace.
    Join,
    /// Something happened to an account's plan ([`Event::detail`]). The account is
    /// [`crate::plan::plan_id`] here, another hash than everywhere else.
    Plan,
    /// A mail about the plan was sent, or not (`client` is `failed` then).
    Mail,
    /// How many accounts are in the trial and pay, and how much ([`Event::totals`]).
    PlanTotals,
}

impl Kind {
    /// The name the event is stored under.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Login => "login",
            Kind::Device => "device",
            Kind::Connect => "connect",
            Kind::Workspace => "workspace",
            Kind::Code => "code",
            Kind::Join => "join",
            Kind::Plan => "plan",
            Kind::Mail => "mail",
            Kind::PlanTotals => "plan_totals",
        }
    }
}

/// One counted event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// What happened.
    pub kind: Kind,
    /// The account's hash ([`subject`] of kind "account").
    pub account: String,
    /// More about the kind: `google` / `dev` for a login; `own` (the room of the account's own
    /// computers), `owner` (a workspace the account created) or `member` (somebody else's) for a
    /// connection; what happened to a plan (`trial`, `paid`, `charge_failed`, …) or which mail it was;
    /// empty otherwise.
    pub detail: &'static str,
    /// `computer` (a bearer token: the daemon or the command) or `browser` (the page's cookie).
    pub client: &'static str,
    /// True when the relay saw this account for the first time ever.
    pub first: bool,
    /// The workspace's hash, or empty.
    pub workspace: String,
    /// The computer's hash (a room socket names the computer's public key), or empty.
    pub machine: String,
    /// The version of smurg that sent the request, or empty ([`client_version`]).
    pub version: String,
    /// The number of accounts this relay has seen, when the event learned it (a login does).
    pub accounts: Option<u64>,
    /// For [`Kind::PlanTotals`]: accounts in the trial, accounts that pay, US cents a month.
    pub totals: Option<(u64, u64, u64)>,
}

impl Event {
    /// An event of `kind` for an account hash, every other field empty.
    pub fn new(kind: Kind, account: String) -> Event {
        Event {
            kind,
            account,
            detail: "",
            client: "",
            first: false,
            workspace: String::new(),
            machine: String::new(),
            version: String::new(),
            accounts: None,
            totals: None,
        }
    }
}

/// Where the relay's shell keeps the events. Writing never waits and never fails a request: a sink
/// that cannot write drops the event.
pub trait Stats: MaybeSend + MaybeSync {
    /// Keeps one event.
    fn record(&self, event: &Event);
}

/// A [`Stats`] that keeps the events in memory (tests). Clones share the list.
#[derive(Debug, Clone, Default)]
pub struct MemoryStats(Arc<Mutex<Vec<Event>>>);

impl MemoryStats {
    /// The events so far, oldest first.
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Stats for MemoryStats {
    fn record(&self, event: &Event) {
        if let Ok(mut g) = self.0.lock() {
            g.push(event.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_differ_by_kind_and_never_show_the_id() {
        let a = subject("account", "google:1234567890");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!a.contains("1234567890"));
        assert_eq!(a, subject("account", "google:1234567890"));
        assert_ne!(a, subject("workspace", "google:1234567890"));
        assert_ne!(a, subject("account", "google:1234567891"));
    }

    #[test]
    fn versions_come_only_from_smurgs_own_user_agent() {
        assert_eq!(client_version(Some("smurg/0.11.0")), "0.11.0");
        assert_eq!(client_version(Some("smurg/0.11.0 (linux)")), "0.11.0");
        assert_eq!(client_version(Some("Mozilla/5.0 smurg/0.11.0")), "");
        assert_eq!(client_version(Some("smurg/0.11.0-beta")), "");
        assert_eq!(client_version(Some("smurg/")), "");
        assert_eq!(client_version(Some("smurg/1.2.3.4.5.6.7.8.9.10")), "");
        assert_eq!(client_version(None), "");
    }

    #[test]
    fn days_are_utc_dates() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(86_399_999), "1970-01-01");
        assert_eq!(day_of(86_400_000), "1970-01-02");
        // 2024-02-29T12:00:00Z and the day after
        assert_eq!(day_of(1_709_208_000_000), "2024-02-29");
        assert_eq!(day_of(1_709_294_400_000), "2024-03-01");
        // 2026-12-22T00:00:00Z
        assert_eq!(day_of(1_797_897_600_000), "2026-12-22");
    }
}
