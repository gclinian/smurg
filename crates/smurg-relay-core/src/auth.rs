//! The relay's configuration, accounts and tokens: session tokens (the bearer of the HTTP API and the
//! room socket), identity tokens (section 4) and the short-lived OAuth transaction token, all EdDSA
//! JWTs signed with the relay's key through the `smurg-proto` helpers. Each kind has its own audience,
//! so one can never be replayed as another.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::relay::{
    CLOCK_LEEWAY_SECS, IDENTITY_TOKEN_TTL_SECS, IdentityClaims, Jwk, Jwks, SESSION_AUDIENCE,
    SESSION_TOKEN_TTL_SECS, SessionClaims, identity_audience, jwt_sign, jwt_verify, own_audience,
};
use smurg_proto::{Error as ProtoError, SigningKey, VerifyingKey};
use std::fmt;

/// The audience of the OAuth transaction token (kept in a cookie during a Google login).
pub const OAUTH_TX_AUDIENCE: &str = "smurg:oauth-tx";
/// The lifetime of an OAuth transaction, in seconds.
pub const OAUTH_TX_TTL_SECS: u64 = 600;
/// The prefix of dev accounts (`dev:<email>`). Such tokens are refused when dev login is off.
pub const DEV_ACCOUNT_PREFIX: &str = "dev:";
/// The prefix of Google accounts (`google:<sub>`).
pub const GOOGLE_ACCOUNT_PREFIX: &str = "google:";

/// Google as the OpenID Connect provider.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleConfig {
    /// The OAuth client id.
    pub client_id: String,
    /// The OAuth client secret (never logged).
    pub client_secret: String,
    /// The authorization endpoint.
    pub authorize_url: String,
    /// The token endpoint.
    pub token_url: String,
    /// The accepted `iss` values of the id token.
    pub issuers: Vec<String>,
}

impl GoogleConfig {
    /// Google's production endpoints for a client.
    pub fn new(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        GoogleConfig {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            issuers: vec!["https://accounts.google.com".into(), "accounts.google.com".into()],
        }
    }
}

impl fmt::Debug for GoogleConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("authorize_url", &self.authorize_url)
            .field("token_url", &self.token_url)
            .finish()
    }
}

/// Everything the router needs to know about this relay.
#[derive(Clone)]
pub struct RelayConfig {
    /// The relay's origin (`https://relay.smurg.ai`, `http://127.0.0.1:8787`), no trailing slash: the
    /// `iss` of every token and the base of every link the relay writes.
    pub issuer: String,
    /// The signing key of the relay's tokens.
    pub signing_key: SigningKey,
    /// The key id of `signing_key` in the JWKS.
    pub kid: String,
    /// Older public keys still published in the JWKS (key rotation).
    pub previous_keys: Vec<Jwk>,
    /// The dev login (`POST /api/dev/login`, the dev form on `/device`). Off in production.
    pub dev_login: bool,
    /// Accept the room socket's bearer as `?token=` (the dev relay). Off in production, where it would
    /// put tokens into request logs.
    pub query_token: bool,
    /// Google login, when configured.
    pub google: Option<GoogleConfig>,
    /// The origins of the web app (`https://app.smurg.ai`): their pages may use the relay with the
    /// browser's login (its cookie), and a login may return to them. Every other origin may not.
    pub web_origins: Vec<String>,
    /// Keep the email addresses of the people who log in ([`crate::contacts`]). `None`: keep none.
    pub contacts: Option<crate::contacts::ContactsConfig>,
    /// Charge for shared workspaces ([`crate::plan`]). `None`: everything is allowed.
    pub plan: Option<crate::plan::PlanConfig>,
    /// Take payments for it ([`crate::billing`]). `None`: nobody can subscribe.
    pub billing: Option<crate::billing::BillingConfig>,
}

impl fmt::Debug for RelayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayConfig")
            .field("issuer", &self.issuer)
            .field("signing_key", &"<redacted>")
            .field("kid", &self.kid)
            .field("dev_login", &self.dev_login)
            .field("query_token", &self.query_token)
            .field("google", &self.google)
            .field("web_origins", &self.web_origins)
            .field("contacts", &self.contacts)
            .field("plan", &self.plan)
            .field("billing", &self.billing)
            .finish()
    }
}

/// The key id of a verify key: the first 8 bytes of SHA-256 of the key, as hex.
pub fn kid_for(key: &VerifyingKey) -> String {
    let h = Sha256::digest(key.as_bytes());
    hex::encode(&h[..8])
}

impl RelayConfig {
    /// A configuration with only the issuer and the key; everything else off.
    pub fn new(issuer: impl Into<String>, signing_key: SigningKey) -> Self {
        let issuer: String = issuer.into();
        let kid = kid_for(&signing_key.verifying_key());
        RelayConfig {
            issuer: issuer.trim_end_matches('/').to_string(),
            signing_key,
            kid,
            previous_keys: Vec::new(),
            dev_login: false,
            query_token: false,
            google: None,
            web_origins: Vec::new(),
            contacts: None,
            plan: None,
            billing: None,
        }
    }

    /// The origins of a comma separated list (`WEB_ORIGINS`), without empty ones and trailing slashes.
    pub fn parse_web_origins(list: &str) -> Vec<String> {
        list.split(',')
            .map(|o| o.trim().trim_end_matches('/').to_string())
            .filter(|o| o.starts_with("https://") || o.starts_with("http://"))
            .collect()
    }

    /// True when `origin` (a browser's `Origin` header) is one of the web app's.
    pub fn is_web_origin(&self, origin: &str) -> bool {
        self.web_origins.iter().any(|o| o == origin)
    }

    /// True when the cookies must be `Secure` (an https issuer).
    pub fn secure_cookies(&self) -> bool {
        self.issuer.starts_with("https://")
    }

    /// The name of the browser session cookie (`__Host-` prefixed over https).
    pub fn session_cookie(&self) -> &'static str {
        if self.secure_cookies() {
            "__Host-smurg_session"
        } else {
            "smurg_session"
        }
    }

    /// The name of the OAuth transaction cookie.
    pub fn tx_cookie(&self) -> &'static str {
        if self.secure_cookies() {
            "__Host-smurg_tx"
        } else {
            "smurg_tx"
        }
    }

    /// The JWKS: the current key, then the previous ones.
    pub fn jwks(&self) -> Jwks {
        let mut keys = vec![Jwk::from_verifying_key(
            &self.signing_key.verifying_key(),
            self.kid.clone(),
        )];
        keys.extend(self.previous_keys.iter().cloned());
        Jwks { keys }
    }
}

/// A logged-in person as the relay knows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// `google:<sub>` or `dev:<email>`.
    pub user: UserId,
    /// The display name.
    pub name: String,
    /// The email (empty when the provider did not verify one).
    pub email: String,
}

/// Why a token was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// Expired.
    Expired,
    /// Anything else: bad signature, audience, issuer, claims, a dev token with dev login off.
    Invalid(String),
}

impl From<ProtoError> for TokenError {
    fn from(e: ProtoError) -> Self {
        match e {
            ProtoError::TokenExpired => TokenError::Expired,
            other => TokenError::Invalid(other.to_string()),
        }
    }
}

/// Cleans a display name: no control characters, trimmed, at most 64 characters; `fallback` when
/// nothing is left.
pub fn clean_name(name: &str, fallback: &str) -> String {
    let s: String = name.chars().filter(|c| !c.is_control()).collect();
    let s: String = s.trim().chars().take(64).collect();
    if s.is_empty() {
        fallback.chars().filter(|c| !c.is_control()).take(64).collect()
    } else {
        s
    }
}

fn plausible_email(e: &str) -> bool {
    !e.is_empty()
        && e.len() <= 120
        && e.bytes().all(|b| b.is_ascii_graphic())
        && e.split_once('@')
            .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
}

/// The dev account of `{name, email}` (`dev:<lowercase email>`), or `None` when the email is not a
/// plausible ASCII address.
pub fn dev_account(name: &str, email: &str) -> Option<Account> {
    let email = email.trim().to_ascii_lowercase();
    if !plausible_email(&email) {
        return None;
    }
    let user = UserId::new(format!("{DEV_ACCOUNT_PREFIX}{email}")).ok()?;
    Some(Account {
        user,
        name: clean_name(name, &email),
        email,
    })
}

/// Signs a session token for `account`, valid for [`SESSION_TOKEN_TTL_SECS`]. `web`: for a browser's
/// cookie, else for a computer.
pub fn issue_session(
    config: &RelayConfig,
    account: &Account,
    web: bool,
    now_secs: u64,
) -> Result<String, ProtoError> {
    let claims = SessionClaims {
        iss: config.issuer.clone(),
        sub: account.user.clone(),
        name: account.name.clone(),
        email: account.email.clone(),
        aud: SESSION_AUDIENCE.to_string(),
        iat: now_secs,
        exp: now_secs + SESSION_TOKEN_TTL_SECS,
        web,
    };
    jwt_sign(&claims, &config.signing_key, &config.kid)
}

/// Verifies a session token: signature (current key only), audience, expiry, issuer, a sane `iat`,
/// and that a dev account is only accepted while dev login is on.
pub fn verify_session(config: &RelayConfig, token: &str, now_secs: u64) -> Result<Account, TokenError> {
    verify_login(config, token, now_secs).map(|(account, _)| account)
}

/// [`verify_session`], and whether the token was made for a browser's cookie.
pub fn verify_login(config: &RelayConfig, token: &str, now_secs: u64) -> Result<(Account, bool), TokenError> {
    let c: SessionClaims = jwt_verify(
        token,
        &config.signing_key.verifying_key(),
        SESSION_AUDIENCE,
        now_secs,
    )?;
    if c.iss != config.issuer {
        return Err(TokenError::Invalid("issuer".into()));
    }
    if c.iat > now_secs + CLOCK_LEEWAY_SECS || c.exp.saturating_sub(c.iat) > SESSION_TOKEN_TTL_SECS {
        return Err(TokenError::Invalid("lifetime".into()));
    }
    if c.sub.as_str().starts_with(DEV_ACCOUNT_PREFIX) && !config.dev_login {
        return Err(TokenError::Invalid("dev account while dev login is off".into()));
    }
    let account = Account {
        user: c.sub,
        name: c.name,
        email: c.email,
    };
    Ok((account, c.web))
}

/// Signs an identity token for `account` on `machine` in `workspace`, valid for
/// [`IDENTITY_TOKEN_TTL_SECS`].
pub fn issue_identity(
    config: &RelayConfig,
    account: &Account,
    workspace: &WorkspaceId,
    machine: &MachineId,
    now_secs: u64,
) -> Result<String, ProtoError> {
    sign_identity(config, account, identity_audience(workspace), machine, now_secs)
}

/// Signs an identity token for `account` on `machine` in the room of the account's own computers
/// (audience [`own_audience`] of the account), valid for [`IDENTITY_TOKEN_TTL_SECS`].
pub fn issue_own_identity(
    config: &RelayConfig,
    account: &Account,
    machine: &MachineId,
    now_secs: u64,
) -> Result<String, ProtoError> {
    sign_identity(config, account, own_audience(&account.user), machine, now_secs)
}

fn sign_identity(
    config: &RelayConfig,
    account: &Account,
    aud: String,
    machine: &MachineId,
    now_secs: u64,
) -> Result<String, ProtoError> {
    let claims = IdentityClaims {
        iss: config.issuer.clone(),
        sub: account.user.clone(),
        name: account.name.clone(),
        email: account.email.clone(),
        aud,
        mk: *machine,
        exp: now_secs + IDENTITY_TOKEN_TTL_SECS,
    };
    jwt_sign(&claims, &config.signing_key, &config.kid)
}

/// The OAuth transaction of a Google login, kept in a signed cookie between `/auth/login` and
/// `/auth/callback`, so the relay keeps no login state of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTx {
    /// The relay's origin.
    pub iss: String,
    /// [`OAUTH_TX_AUDIENCE`].
    pub aud: String,
    /// Expiry, seconds.
    pub exp: u64,
    /// The OAuth `state`.
    pub state: String,
    /// The PKCE verifier.
    pub verifier: String,
    /// The OIDC nonce.
    pub nonce: String,
    /// Where to go after the login (a path on the relay).
    pub return_to: String,
    /// The page this login started from said that the email address is kept, and for what.
    #[serde(default)]
    pub notice: bool,
}

/// Signs an OAuth transaction.
pub fn issue_tx(config: &RelayConfig, tx: &OAuthTx) -> Result<String, ProtoError> {
    jwt_sign(tx, &config.signing_key, &config.kid)
}

/// Verifies an OAuth transaction token.
pub fn verify_tx(config: &RelayConfig, token: &str, now_secs: u64) -> Result<OAuthTx, TokenError> {
    let tx: OAuthTx = jwt_verify(
        token,
        &config.signing_key.verifying_key(),
        OAUTH_TX_AUDIENCE,
        now_secs,
    )?;
    if tx.iss != config.issuer {
        return Err(TokenError::Invalid("issuer".into()));
    }
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smurg_proto::relay::jwt_verify_jwks;

    fn cfg() -> RelayConfig {
        RelayConfig::new("https://relay.example/", SigningKey::from_bytes(&[5; 32]))
    }

    #[test]
    fn session_round_trip_and_rules() {
        let mut c = cfg();
        assert_eq!(c.issuer, "https://relay.example");
        let a = dev_account("Ian", " Ian@Example.com ").unwrap();
        assert_eq!(a.user.as_str(), "dev:ian@example.com");
        let t = issue_session(&c, &a, false, 1000).unwrap();
        // dev account refused while dev login is off
        assert!(verify_session(&c, &t, 1000).is_err());
        c.dev_login = true;
        assert_eq!(verify_session(&c, &t, 1000).unwrap(), a);
        assert_eq!(verify_login(&c, &t, 1000).unwrap(), (a.clone(), false));
        let web = issue_session(&c, &a, true, 1000).unwrap();
        assert_eq!(verify_login(&c, &web, 1000).unwrap(), (a.clone(), true));
        assert_eq!(
            verify_session(&c, &t, 1000 + SESSION_TOKEN_TTL_SECS + CLOCK_LEEWAY_SECS),
            Err(TokenError::Expired)
        );
        // another issuer
        let mut other = c.clone();
        other.issuer = "https://evil.example".into();
        assert!(verify_session(&other, &t, 1000).is_err());
        // an identity token is not a session token
        let ws = WorkspaceId::from_random_bytes([1; 16]);
        let id = issue_identity(&c, &a, &ws, &MachineId::from_bytes([2; 16]), 1000).unwrap();
        assert!(verify_session(&c, &id, 1000).is_err());
        let claims: IdentityClaims = jwt_verify_jwks(&id, &c.jwks(), &identity_audience(&ws), 1000).unwrap();
        assert_eq!(claims.exp, 1000 + IDENTITY_TOKEN_TTL_SECS);
        assert_eq!(claims.mk, MachineId::from_bytes([2; 16]));
        // a session token is not a tx token
        assert!(verify_tx(&c, &t, 1000).is_err());
    }

    #[test]
    fn names_and_emails() {
        assert!(dev_account("x", "no-at").is_none());
        assert!(dev_account("x", "a b@c").is_none());
        assert!(dev_account("x", "é@c").is_none());
        assert_eq!(clean_name("  a\u{7}b  ", "f"), "ab");
        assert_eq!(clean_name(" \n ", "fallback"), "fallback");
        assert_eq!(clean_name(&"x".repeat(100), "f").len(), 64);
        let dbg = format!("{:?}", cfg());
        assert!(dbg.contains("<redacted>"));
    }
}
