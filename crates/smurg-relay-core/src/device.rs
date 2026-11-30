//! Pieces of the device-code login (RFC 8628 shape, DESIGN.md section 5): user codes, the stored
//! record, the rate-limit windows.

use crate::auth::Account;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The user-code alphabet of RFC 8628 section 6.1 (no vowels, no look-alikes).
pub const USER_CODE_ALPHABET: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
/// Characters in a user code (shown as `XXXX-XXXX`).
pub const USER_CODE_LEN: usize = 8;
/// A poll this much earlier than the interval still counts as on time (network jitter).
pub const POLL_SLACK_MS: u64 = 1_000;
/// What every `slow_down` adds to the interval (RFC 8628 section 3.5).
pub const SLOW_DOWN_SECS: u64 = 5;

/// The rate limits of the device login, all over one fixed window.
pub mod limits {
    /// The window, in milliseconds (10 minutes).
    pub const WINDOW_MS: u64 = 10 * 60_000;
    /// Logins started per client address per window.
    pub const STARTS_PER_IP: u32 = 30;
    /// Wrong user codes one browser account may enter per window.
    pub const WRONG_CODES_PER_ACCOUNT: u32 = 10;
    /// Wrong user codes per client address per window.
    pub const WRONG_CODES_PER_IP: u32 = 30;
}

/// The state of one login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    /// Waiting for the browser.
    Pending,
    /// Allowed by `account`.
    Approved,
    /// Denied in the browser.
    Denied,
}

/// What the relay stores about one login, under `device:<USERCODE>`, until the client collects the
/// outcome or it expires. The device code's secret itself is never stored, only its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// The normalized user code (`BCDFGHJK`).
    pub user_code: String,
    /// Hex SHA-256 of the secret part of the device code.
    pub secret_hash: String,
    /// Milliseconds.
    pub created_at: u64,
    /// Milliseconds.
    pub expires_at: u64,
    /// The current poll interval, milliseconds (grows with every `slow_down`).
    pub interval_ms: u64,
    /// The last poll, milliseconds.
    pub last_poll: Option<u64>,
    /// Where the start request came from (shown on the confirmation screen).
    pub ip: Option<String>,
    /// The state.
    pub status: DeviceStatus,
    /// The account that allowed it.
    pub account: Option<Account>,
}

impl DeviceRecord {
    /// True when the secret's hash matches (constant time).
    pub fn secret_matches(&self, secret: &str) -> bool {
        let h = secret_hash(secret);
        bool::from(h.as_bytes().ct_eq(self.secret_hash.as_bytes()))
    }
}

/// The storage key of a login.
pub fn record_key(user_code: &str) -> String {
    format!("device:{user_code}")
}

/// Hex SHA-256 of a device code's secret.
pub fn secret_hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// A user code from random bytes by rejection sampling; `None` when the bytes ran out (the caller draws
/// more).
pub fn user_code_from(bytes: &[u8]) -> Option<String> {
    let size = USER_CODE_ALPHABET.len();
    let limit = 256 - (256 % size);
    let mut code = String::with_capacity(USER_CODE_LEN);
    for &b in bytes {
        if usize::from(b) < limit {
            code.push(char::from(USER_CODE_ALPHABET[usize::from(b) % size]));
            if code.len() == USER_CODE_LEN {
                return Some(code);
            }
        }
    }
    None
}

/// `BCDF-GHJK`.
pub fn format_user_code(code: &str) -> String {
    if code.len() == USER_CODE_LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

/// What a person typed (any case, with dashes or spaces) as a normalized user code, or `None` when it
/// cannot be one.
pub fn normalize_user_code(typed: &str) -> Option<String> {
    if typed.len() > 32 {
        return None;
    }
    let code: String = typed
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == USER_CODE_LEN && code.bytes().all(|b| USER_CODE_ALPHABET.contains(&b))).then_some(code)
}

/// Splits a device code `<USERCODE>.<secret>`.
pub fn split_device_code(device_code: &str) -> Option<(String, &str)> {
    if device_code.len() > 128 {
        return None;
    }
    let (code, secret) = device_code.split_once('.')?;
    let code = normalize_user_code(code)?;
    if secret.len() < 32
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some((code, secret))
}

/// A fixed-window counter, stored under `limit:<kind>:<hash of the key>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// The end of the window, milliseconds.
    pub end: u64,
    /// Events counted in it.
    pub count: u32,
}

impl Window {
    /// True when the window is live and full.
    pub fn blocks(&self, max: u32, now: u64) -> bool {
        self.end > now && self.count >= max
    }

    /// The window after one more event at `now`.
    pub fn take(this: Option<Window>, now: u64) -> Window {
        match this {
            Some(w) if w.end > now => Window {
                end: w.end,
                count: w.count.saturating_add(1),
            },
            _ => Window {
                end: now + limits::WINDOW_MS,
                count: 1,
            },
        }
    }
}

/// The storage key of a counter: the key (an address or an account id) is hashed, so the store never
/// holds addresses in the clear.
pub fn limit_key(kind: &str, key: &str) -> String {
    let h = Sha256::digest(format!("smurg-limit:{kind}:{key}").as_bytes());
    format!("limit:{kind}:{}", hex::encode(&h[..16]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_codes() {
        let c = user_code_from(&[0, 1, 2, 3, 255, 4, 5, 6, 7]).unwrap();
        assert_eq!(c, "BCDFGHJK");
        assert!(user_code_from(&[255; 30]).is_none());
        assert_eq!(format_user_code(&c), "BCDF-GHJK");
        assert_eq!(normalize_user_code("bcdf-ghjk").as_deref(), Some("BCDFGHJK"));
        assert_eq!(normalize_user_code("BCDF GHJK").as_deref(), Some("BCDFGHJK"));
        assert!(normalize_user_code("BCDF-GHJA").is_none());
        assert!(normalize_user_code("BCDF").is_none());
        let secret = "a".repeat(43);
        let dc = format!("BCDFGHJK.{secret}");
        let (code, s) = split_device_code(&dc).unwrap();
        assert_eq!((code.as_str(), s), ("BCDFGHJK", secret.as_str()));
        assert!(split_device_code("BCDFGHJK.short").is_none());
        assert!(split_device_code("BCDFGHJK").is_none());
    }

    #[test]
    fn windows() {
        let w = Window::take(None, 0);
        assert_eq!(w.count, 1);
        let w = Window::take(Some(w), 10);
        assert_eq!(w.count, 2);
        assert!(w.blocks(2, 10));
        assert!(!w.blocks(2, limits::WINDOW_MS));
        assert_eq!(Window::take(Some(w), limits::WINDOW_MS).count, 1);
        assert_ne!(limit_key("ip", "1.2.3.4"), limit_key("ip", "1.2.3.5"));
        assert!(!limit_key("ip", "1.2.3.4").contains("1.2.3.4"));
    }
}
