//! Every HTTP route of the relay (DESIGN.md section 5), over plain [`Request`] / [`Response`] values,
//! so both shells share them. The room socket's upgrade is the shell's; [`Relay::admit`] does its
//! checks (path, machine id, bearer, claim) first.

use crate::auth::{
    Account, GOOGLE_ACCOUNT_PREFIX, OAUTH_TX_AUDIENCE, OAUTH_TX_TTL_SECS, OAuthTx, RelayConfig, TokenError,
    clean_name, dev_account, issue_identity, issue_own_identity, issue_session, issue_tx, verify_login,
    verify_session, verify_tx,
};
use crate::billing::{self, Billing, Fault};
use crate::contacts;
use crate::device::{
    DeviceRecord, DeviceStatus, POLL_SLACK_MS, SLOW_DOWN_SECS, Window, format_user_code, limit_key, limits,
    normalize_user_code, record_key, split_device_code, user_code_from,
};
use crate::http::{
    MAX_BODY_BYTES, Request, Response, encode_urlencoded, parse_urlencoded, percent_decode, read_cookie,
    set_cookie,
};
use crate::pages;
use crate::plan::{self, Gate};
use crate::platform::{Clock, JsonApi, OidcClient, OutboundRequest, Random, Storage, StorageError};
use crate::room::Access;
use crate::stats::{ACCOUNTS_KEY, Event, Kind, Stats, account_key, client_version, day_of, subject};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smurg_proto::ErrorCode;
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::invite::Invite;
use smurg_proto::relay::{
    Bytes32, CLOCK_LEEWAY_SECS, CancelRequest, CheckoutRequest, ClaimWorkspaceRequest,
    ClaimWorkspaceResponse, CodeCreateRequest, CodeCreateResponse, CodeLookupResponse, CodeRemoveRequest,
    DEVICE_CODE_TTL_SECS, DEVICE_POLL_INTERVAL_SECS, DevLoginRequest, DevicePollRequest, DevicePollResponse,
    DeviceStartResponse, IdentityRequest, IdentityResponse, MAX_TOKEN_BYTES, MeResponse, MembersReport,
    MembersReportResponse, OwnIdentityRequest, PageResponse, PlaceRequest, PlaceResponse, PlacesRequest,
    PlanState, REASON_HEADER, SESSION_TOKEN_TTL_SECS, SessionTokenResponse, SharingRequest, paths, price,
};
use smurg_proto::roster::MAX_MEMBERS;
use subtle::ConstantTimeEq;

/// The path of the dev login form on `/device` (dev login only).
pub const DEV_FORM_PATH: &str = "/auth/dev";
/// The path that starts a Google login.
pub const LOGIN_PATH: &str = "/auth/login";
/// Google's redirect target.
pub const CALLBACK_PATH: &str = "/auth/callback";
/// Clears the browser session cookie.
pub const LOGOUT_PATH: &str = paths::LOGOUT;

/// What the relay stores about a workspace's code, under `code:<CODE>`. The link holds the secret of an
/// invite that lets nobody in without the workspace's owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRecord {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// The invite link.
    pub link: String,
    /// Milliseconds.
    pub created_at: u64,
}

/// The storage key of a workspace's code.
pub fn code_key(code: &str) -> String {
    format!("code:{code}")
}

/// The storage key of the code a workspace has now.
pub fn code_of_key(workspace: &WorkspaceId) -> String {
    format!("code-of:{workspace}")
}

/// The longest invite link a code may stand for.
const MAX_LINK_BYTES: usize = 1024;

/// Who claimed a workspace, stored under `claim:<workspace id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRecord {
    /// The claimant.
    pub owner_user: UserId,
    /// Milliseconds.
    pub created_at: u64,
    /// When the owner deleted the workspace. The id stays claimed, so that nobody else can take it, but
    /// it no longer counts among the account's claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// It was deleted and is still in the account's count: that is taken back with the next word of its
    /// owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counted: bool,
}

/// The storage key of a workspace claim.
pub fn claim_key(workspace: &WorkspaceId) -> String {
    format!("claim:{workspace}")
}

/// The per-account limits of the relay, all over the device login's fixed window
/// ([`crate::device::limits::WINDOW_MS`], 10 minutes) unless said otherwise.
pub mod account_limits {
    /// Room socket requests per account and workspace per window.
    pub const ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE: u32 = 120;
    /// Failed (wrong or missing) admission proofs per account and workspace per window; once reached,
    /// the account's room requests for that workspace are refused until the window ends.
    pub const FAILED_PROOFS_PER_ACCOUNT_WORKSPACE: u32 = 20;
    /// Workspace ids one account may claim; a deleted workspace gives its claim back.
    pub const CLAIMS_PER_ACCOUNT: u32 = 50;
    /// Identity tokens one account may get per window.
    pub const IDENTITY_TOKENS_PER_ACCOUNT: u32 = 120;
    /// Workspace codes one account may make per window.
    pub const CODES_PER_ACCOUNT: u32 = 60;
    /// Reports of members and requests for a place per account per window.
    pub const REPORTS_PER_ACCOUNT: u32 = 600;
    /// Requests about the subscription per account per window.
    pub const PLAN_REQUESTS_PER_ACCOUNT: u32 = 60;
    /// Wrong workspace codes one account may type per window.
    pub const WRONG_WORKSPACE_CODES_PER_ACCOUNT: u32 = 20;
}

/// How many workspace ids an account claimed, stored under `claims:<hash of the account>`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCount {
    /// The number of claims.
    pub count: u32,
}

fn room_limit_subject(user: &UserId, workspace: &WorkspaceId) -> String {
    format!("{user}:{workspace}")
}

/// Counts a failed (wrong or late) admission proof of `user` in `workspace`: the shell calls it after
/// executing a [`crate::admission::ProofOutcome::Refused`] or a timeout. Enough of them block the
/// account's room requests for that workspace ([`account_limits::FAILED_PROOFS_PER_ACCOUNT_WORKSPACE`]).
pub async fn note_failed_proof<S: Storage>(
    storage: &S,
    now_ms: u64,
    user: &UserId,
    workspace: &WorkspaceId,
) -> Result<(), StorageError> {
    let k = limit_key("room-fail", &room_limit_subject(user, workspace));
    let w: Option<Window> = storage.get(&k).await?.and_then(|v| serde_json::from_str(&v).ok());
    let w = Window::take(w, now_ms);
    let v = serde_json::to_string(&w).map_err(|_| StorageError("cannot encode a window".into()))?;
    storage.put(&k, v, Some(w.end)).await
}

fn too_many(w: &Window, now: u64, message: &str) -> Response {
    Response::error(429, ErrorCode::Unavailable, message)
        .with_header("retry-after", (w.end.saturating_sub(now) / 1000 + 1).to_string())
}

/// A room socket request that passed every check: the shell upgrades it, sends the admission
/// challenge ([`crate::admission::PendingProof::new`]) and, once the key is proven, calls
/// [`crate::Room::connect`] with `account.user` and `machine`.
///
/// An own room (`own`, from `GET /ws/own`) is the room of one account's own computers. Its
/// `workspace` is [`WorkspaceId::own_room`] of the account, which a workspace claim may also name: a
/// shell must keep own rooms and workspace rooms apart (another key, another Durable Object name) and
/// put a socket into an own room only when [`Admission::fits_own_room`] holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    /// The workspace (the room); for an own room, [`WorkspaceId::own_room`] of the account, the id the
    /// admission proof is made over.
    pub workspace: WorkspaceId,
    /// The machine id derived from [`Admission::machine_key`].
    pub machine: MachineId,
    /// The machine's X25519 public key from `?key=` (base64url).
    pub machine_key: [u8; 32],
    /// The account of the bearer.
    pub account: Account,
    /// The account that claimed the workspace; for an own room, the account itself.
    pub owner_user: UserId,
    /// True for the room of the account's own computers (`GET /ws/own`).
    pub own: bool,
    /// What the account may do in the room ([`crate::plan`]).
    pub access: Access,
}

impl Admission {
    /// For an own room: the bearer's account is the room's account and the room id is the one derived
    /// from it. Always true for a workspace's room. Shells check it where the socket enters the room.
    pub fn fits_own_room(&self) -> bool {
        own_room_fits(self.own, &self.account.user, &self.owner_user, &self.workspace)
    }
}

/// [`Admission::fits_own_room`] over the values one by one (a Durable Object gets them in internal
/// headers): for an own room, `user` is `owner_user` and `workspace` is [`WorkspaceId::own_room`] of
/// it. Always true when `own` is false.
pub fn own_room_fits(own: bool, user: &UserId, owner_user: &UserId, workspace: &WorkspaceId) -> bool {
    !own || (user == owner_user && *workspace == WorkspaceId::own_room(user))
}

/// The relay: configuration plus what the shell provides.
pub struct Relay<S, O> {
    config: RelayConfig,
    storage: S,
    oidc: O,
    clock: Box<dyn Clock>,
    random: Box<dyn Random>,
    stats: Option<Box<dyn Stats>>,
    payments: Option<Box<dyn JsonApi>>,
}

fn unavailable(e: &StorageError) -> Response {
    // The storage error text never carries secrets (keys and values are not in it).
    Response::error(
        503,
        ErrorCode::Unavailable,
        &format!("relay storage is unavailable: {}", e.0),
    )
}

fn with_rooms(mut r: Response, rooms: Vec<WorkspaceId>) -> Response {
    r.rooms.extend(rooms);
    r.rooms.sort_unstable();
    r.rooms.dedup();
    r
}

/// What the page is told when the payment service did not do it: `402` when the card was not charged,
/// `503` to try again.
fn payment_error(f: &Fault) -> Response {
    match f {
        Fault::Payment => Response::error(
            402,
            ErrorCode::Conflict,
            "the card was not charged; nothing changed",
        ),
        Fault::Later(why) => Response::error(
            503,
            ErrorCode::Unavailable,
            &format!("the payment service: {why}"),
        ),
        Fault::Refused(why) => {
            Response::error(409, ErrorCode::Conflict, &format!("the payment service: {why}"))
        }
    }
}

fn method_not_allowed() -> Response {
    Response::error(405, ErrorCode::BadRequest, "method not allowed")
}

fn not_found() -> Response {
    Response::error(404, ErrorCode::NotFound, "no such route")
}

fn json_body<T: DeserializeOwned>(req: &Request) -> Result<T, Response> {
    if req.body.len() > MAX_BODY_BYTES {
        return Err(Response::error(
            413,
            ErrorCode::TooLarge,
            "request body too large",
        ));
    }
    serde_json::from_slice(&req.body)
        .map_err(|e| Response::error(400, ErrorCode::BadRequest, &format!("bad JSON body: {e}")))
}

fn form_body(req: &Request) -> Result<Vec<(String, String)>, Response> {
    if req.body.len() > MAX_BODY_BYTES {
        return Err(Response::error(
            413,
            ErrorCode::TooLarge,
            "request body too large",
        ));
    }
    let ct = req.header_value("content-type").unwrap_or("");
    if !ct
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        return Err(Response::html(
            400,
            pages::message("Cannot continue", "Expected a form."),
        ));
    }
    let text = std::str::from_utf8(&req.body)
        .map_err(|_| Response::html(400, pages::message("Cannot continue", "The form is not UTF-8.")))?;
    Ok(parse_urlencoded(text))
}

fn field<'a>(form: &'a [(String, String)], name: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// A path on this relay to go back to after a login: starts with one `/`, no backslash or control
/// characters, at most 2048 bytes.
fn safe_return_to(raw: Option<&str>) -> Option<String> {
    let raw = raw.unwrap_or("/device");
    if raw.is_empty() {
        return Some("/device".into());
    }
    let ok = raw.len() <= 2048
        && raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.contains('\\')
        && !raw.chars().any(char::is_control);
    ok.then(|| raw.to_string())
}

fn ct_eq_str(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn b64url(bytes: &[u8]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

fn token_error(e: &TokenError) -> Response {
    match e {
        TokenError::Expired => Response::error(401, ErrorCode::TokenExpired, "the session token expired"),
        TokenError::Invalid(_) => {
            Response::error(401, ErrorCode::Unauthorized, "the session token is invalid")
        }
    }
}

fn plausible_token(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_TOKEN_BYTES
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The bearer token of an `Authorization` header.
pub fn bearer(req: &Request) -> Option<&str> {
    let h = req.header_value("authorization")?;
    let (scheme, token) = h.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && plausible_token(token.trim())).then(|| token.trim())
}

impl<S: Storage, O: OidcClient> Relay<S, O> {
    /// A relay around the shell's pieces.
    pub fn new(
        config: RelayConfig,
        storage: S,
        oidc: O,
        clock: Box<dyn Clock>,
        random: Box<dyn Random>,
    ) -> Self {
        Relay {
            config,
            storage,
            oidc,
            clock,
            random,
            stats: None,
            payments: None,
        }
    }

    /// The same relay, counting what happens into `stats` ([`crate::stats`]). Without this call a
    /// relay counts nothing and stores nothing for it.
    #[must_use]
    pub fn with_stats(mut self, stats: Box<dyn Stats>) -> Self {
        self.stats = Some(stats);
        self
    }

    /// The same relay with the API of its payment service ([`crate::billing`]).
    #[must_use]
    pub fn with_payments(mut self, api: Box<dyn JsonApi>) -> Self {
        self.payments = Some(api);
        self
    }

    /// The configuration.
    pub fn config(&self) -> &RelayConfig {
        &self.config
    }

    /// The storage.
    pub fn storage(&self) -> &S {
        &self.storage
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    fn now_secs(&self) -> u64 {
        self.clock.now_ms() / 1000
    }

    fn random_bytes<const N: usize>(&self) -> Result<[u8; N], Response> {
        let mut a = [0u8; N];
        self.random
            .fill(&mut a)
            .map_err(|_| Response::error(503, ErrorCode::Unavailable, "no randomness available"))?;
        Ok(a)
    }

    async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, Response> {
        match self.storage.get(key).await {
            Ok(Some(v)) => Ok(serde_json::from_str(&v).ok()),
            Ok(None) => Ok(None),
            Err(e) => Err(unavailable(&e)),
        }
    }

    async fn put_json<T: Serialize>(
        &self,
        key: &str,
        value: &T,
        expires: Option<u64>,
    ) -> Result<(), Response> {
        let v = serde_json::to_string(value)
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot encode a record"))?;
        self.storage
            .put(key, v, expires)
            .await
            .map_err(|e| unavailable(&e))
    }

    /// Counts one event of `user`, when this relay counts at all ([`Relay::with_stats`]). For a login,
    /// a computer's login and a connection it also notes the account: the first time ever, the day is
    /// stored under the account's hash and the number of accounts goes up by one. Nothing here can fail
    /// the request: a storage error only loses the count.
    async fn count(&self, req: &Request, kind: Kind, user: &UserId, fill: impl FnOnce(&mut Event)) {
        let Some(stats) = &self.stats else {
            return;
        };
        let mut e = Event::new(kind, subject("account", user.as_str()));
        e.client = if bearer(req).is_some() {
            "computer"
        } else {
            "browser"
        };
        e.version = client_version(req.header_value("user-agent"));
        if matches!(kind, Kind::Login | Kind::Device | Kind::Connect) {
            let seen = serde_json::json!({ "first": day_of(self.now_ms()) }).to_string();
            match self
                .storage
                .put_if_absent(&account_key(&e.account), seen, None)
                .await
            {
                Ok(true) => {
                    e.first = true;
                    e.accounts = self.storage.add(ACCOUNTS_KEY, 1).await.ok();
                }
                Ok(false) if kind == Kind::Login => {
                    e.accounts = self
                        .storage
                        .get(ACCOUNTS_KEY)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok());
                }
                _ => {}
            }
        }
        fill(&mut e);
        stats.record(&e);
    }

    /// The account that claimed `workspace`, if any.
    pub async fn claim_owner(&self, workspace: &WorkspaceId) -> Result<Option<UserId>, StorageError> {
        let Some(v) = self.storage.get(&claim_key(workspace)).await? else {
            return Ok(None);
        };
        let rec: ClaimRecord =
            serde_json::from_str(&v).map_err(|_| StorageError("unreadable claim record".into()))?;
        Ok(Some(rec.owner_user))
    }

    /// The account of the request: its bearer token (`Authorization: Bearer …`), else the browser's
    /// login when a page of the web app sent it ([`Relay::web_account`]).
    pub fn authenticate(&self, req: &Request) -> Result<Account, Response> {
        let Some(token) = bearer(req) else {
            return self
                .web_account(req)
                .ok_or_else(|| Response::error(401, ErrorCode::Unauthorized, "a bearer token is required"));
        };
        verify_session(&self.config, token, self.now_secs()).map_err(|e| token_error(&e))
    }

    /// The origin of the web app that sent the request, if one did. Browsers set `Origin` themselves on
    /// every cross-origin request and WebSocket, so another site's page cannot pass here.
    fn web_origin<'a>(&self, req: &'a Request) -> Option<&'a str> {
        req.header_value("origin")
            .filter(|o| self.config.is_web_origin(o))
    }

    /// The account of the browser's session cookie, only for a page of the web app.
    fn web_account(&self, req: &Request) -> Option<Account> {
        self.web_origin(req)?;
        self.browser_account(req)
    }

    /// The account of the browser's session cookie (the `/device` pages; [`Relay::web_account`] after it
    /// checked the origin).
    fn browser_account(&self, req: &Request) -> Option<Account> {
        let token = read_cookie(req.header_value("cookie"), self.config.session_cookie())?;
        verify_session(&self.config, &token, self.now_secs()).ok()
    }

    /// Only the relay's own pages may change a login: a same-origin form post (the browser's `Origin`
    /// is this relay; `Sec-Fetch-Site`, when sent, is `same-origin`). No `Origin` is refused.
    fn same_origin(&self, req: &Request) -> bool {
        if req
            .header_value("sec-fetch-site")
            .is_some_and(|s| s != "same-origin")
        {
            return false;
        }
        req.header_value("origin") == Some(self.config.issuer.as_str())
    }

    /// Counts a failed admission proof ([`note_failed_proof`] over this relay's storage and clock).
    pub async fn note_failed_proof(
        &self,
        user: &UserId,
        workspace: &WorkspaceId,
    ) -> Result<(), StorageError> {
        note_failed_proof(&self.storage, self.now_ms(), user, workspace).await
    }

    /// The rate limits of room requests: failed proofs and attempts per account and workspace.
    async fn room_limits(&self, user: &UserId, workspace: &WorkspaceId) -> Result<(), Response> {
        let now = self.now_ms();
        let subject = room_limit_subject(user, workspace);
        let fails: Option<Window> = self.get_json(&limit_key("room-fail", &subject)).await?;
        if let Some(w) = fails.filter(|w| w.blocks(account_limits::FAILED_PROOFS_PER_ACCOUNT_WORKSPACE, now))
        {
            return Err(too_many(
                &w,
                now,
                "too many failed admission proofs for this workspace; try later",
            ));
        }
        let k = limit_key("room-attempt", &subject);
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(account_limits::ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE, now)) {
            return Err(too_many(
                &w,
                now,
                "too many room connections for this workspace; try later",
            ));
        }
        let w = Window::take(w, now);
        self.put_json(&k, &w, Some(w.end)).await
    }

    /// The checks of `GET /ws/<workspace>?key=<machine public key>` before the upgrade: the workspace
    /// id, the key (32 bytes base64url; the machine id is derived from it), the bearer
    /// (`Authorization`, or `?token=` when [`RelayConfig::query_token`] is on), that the workspace is
    /// claimed, and the per-account rate limits ([`account_limits`]). The error response is sent instead of
    /// upgrading. The key is not proven yet: the shell runs the admission proof
    /// ([`crate::admission`]) before the socket joins the room.
    ///
    /// `GET /ws/own?key=…` is the room of the bearer's own computers: the same checks except the
    /// claim, with [`WorkspaceId::own_room`] of the account in the place of the workspace id and
    /// [`Admission::own`] set. No other path names that room.
    pub async fn admit(&self, req: &Request) -> Result<Admission, Response> {
        let a = self.admit_checks(req).await?;
        // As the checks chose the account: a bearer, else (a local relay only) a plausible `?token=`,
        // else the page's cookie.
        let by_token = bearer(req).is_some()
            || (self.config.query_token && req.query_param("token").is_some_and(|t| plausible_token(&t)));
        self.count(req, Kind::Connect, &a.account.user, |e| {
            e.detail = if a.own {
                "own"
            } else if a.account.user == a.owner_user {
                "owner"
            } else {
                "member"
            };
            e.client = if by_token { "computer" } else { "browser" };
            if !a.own {
                e.workspace = subject("workspace", &a.workspace.to_string());
            }
            e.machine = subject("machine", &a.machine.to_string());
        })
        .await;
        Ok(a)
    }

    /// [`Relay::admit`] without counting the connection.
    async fn admit_checks(&self, req: &Request) -> Result<Admission, Response> {
        if req.method != "GET" {
            return Err(method_not_allowed());
        }
        // `own` is matched first: it is no workspace id, and every other id that does not parse keeps
        // the 404 by which a new daemon recognises an old relay.
        let own = req.path == paths::OWN_ROOM;
        let ws = if own {
            None
        } else {
            Some(
                req.path
                    .strip_prefix(paths::WS_PREFIX)
                    .and_then(|s| s.parse::<WorkspaceId>().ok())
                    .ok_or_else(|| Response::error(404, ErrorCode::InvalidId, "not a workspace id"))?,
            )
        };
        let machine_key = match req.query_param("key") {
            Some(k) => {
                Bytes32::from_base64url(&k)
                    .map_err(|_| {
                        Response::error(
                            400,
                            ErrorCode::InvalidId,
                            "?key= must be the machine's X25519 public key (32 bytes, base64url)",
                        )
                    })?
                    .0
            }
            None if req.query_param("machine").is_some() => {
                return Err(Response::error(
                    400,
                    ErrorCode::ProtocolMismatch,
                    "this smurg is too old for this relay: the room socket needs ?key= and a proof of \
                     the machine key; update smurg",
                ));
            }
            None => {
                return Err(Response::error(
                    400,
                    ErrorCode::InvalidId,
                    "?key= (the machine's X25519 public key) is required",
                ));
            }
        };
        let machine = MachineId::from_noise_key(&machine_key);
        let query_token = if self.config.query_token {
            req.query_param("token").filter(|t| plausible_token(t))
        } else {
            None
        };
        let account = match (bearer(req), query_token.as_deref()) {
            (Some(t), _) | (None, Some(t)) => {
                verify_session(&self.config, t, self.now_secs()).map_err(|e| token_error(&e))?
            }
            (None, None) => self
                .web_account(req)
                .ok_or_else(|| Response::error(401, ErrorCode::Unauthorized, "a bearer token is required"))?,
        };
        let (ws, owner_user) = match ws {
            None => (WorkspaceId::own_room(&account.user), account.user.clone()),
            Some(ws) => match self.claim_owner(&ws).await {
                Ok(Some(o)) => (ws, o),
                Ok(None) => {
                    return Err(Response::error(
                        404,
                        ErrorCode::NoWorkspace,
                        "the workspace is not claimed",
                    ));
                }
                Err(e) => return Err(unavailable(&e)),
            },
        };
        self.room_limits(&account.user, &ws).await?;
        let access = if own || account.user == owner_user {
            Access::default()
        } else {
            self.access_of(&account.user, &ws, &owner_user).await?
        };
        // A browser cannot read a refused upgrade: it gets its `bye` in the room.
        let by_browser = bearer(req).is_none() && query_token.is_none();
        if let Access::Refused { reason, .. } = &access
            && !by_browser
        {
            return Err(Response::error(403, ErrorCode::Forbidden, reason).with_header(REASON_HEADER, reason));
        }
        Ok(Admission {
            workspace: ws,
            machine,
            machine_key,
            account,
            owner_user,
            own,
            access,
        })
    }

    /// What `user`, who is not the owner, may do in a workspace's room.
    async fn access_of(&self, user: &UserId, ws: &WorkspaceId, owner: &UserId) -> Result<Access, Response> {
        let Some(cfg) = &self.config.plan else {
            return Ok(Access::default());
        };
        let now = self.now_ms();
        Gate::load(&self.storage, cfg, *ws, owner.clone(), now)
            .await
            .map(|g| g.access(user, now))
            .map_err(|e| unavailable(&e))
    }

    /// Answers one HTTP request.
    pub async fn handle(&self, req: &Request) -> Response {
        let web = self.web_origin(req);
        if req.method == "OPTIONS" && web.is_some() {
            let mut r = Response::json(200, &serde_json::json!({}));
            r.status = 204;
            r.body.clear();
            return self
                .for_web(r, web)
                .with_header("access-control-allow-methods", "GET, POST")
                .with_header("access-control-allow-headers", "content-type")
                .with_header("access-control-max-age", "600");
        }
        match self.route(req).await {
            Ok(r) | Err(r) => self.for_web(r, web),
        }
    }

    /// Lets the page of the web app read the answer (it was sent with the browser's login).
    fn for_web(&self, mut r: Response, web: Option<&str>) -> Response {
        let Some(o) = web else { return r };
        // A browser takes no `*` (the keys have it) for a request with its login.
        r.headers.retain(|(n, _)| n != "access-control-allow-origin");
        r.with_header("access-control-allow-origin", o)
            .with_header("access-control-allow-credentials", "true")
            .with_header("vary", "Origin")
    }

    async fn route(&self, req: &Request) -> Result<Response, Response> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match p {
            "/" => match m {
                "GET" | "HEAD" => Ok(Response::html(
                    200,
                    pages::message(
                        "smurg relay",
                        "This is a smurg relay. Use the smurg command to connect.",
                    ),
                )),
                _ => Err(method_not_allowed()),
            },
            paths::DEVICE_START => self.post(m).map(|()| self.device_start(req))?.await,
            paths::DEVICE_POLL => self.post(m).map(|()| self.device_poll(req))?.await,
            paths::DEVICE_PAGE => match m {
                "GET" => self.device_page(req).await,
                "POST" => self.device_form(req).await,
                _ => Err(method_not_allowed()),
            },
            paths::DEV_LOGIN => {
                if !self.config.dev_login {
                    return Err(not_found());
                }
                self.post(m)?;
                self.dev_login(req).await
            }
            DEV_FORM_PATH => {
                if !self.config.dev_login {
                    return Err(not_found());
                }
                self.post(m)?;
                self.dev_form(req).await
            }
            paths::WORKSPACES => self.post(m).map(|()| self.claim(req))?.await,
            paths::MEMBERS => self.post(m).map(|()| self.members(req))?.await,
            paths::PLACE => self.post(m).map(|()| self.place(req))?.await,
            paths::PLAN => match m {
                "GET" => {
                    let a = self.authenticate(req)?;
                    self.plan_view(&a.user).await
                }
                _ => Err(method_not_allowed()),
            },
            paths::PLAN_CHECKOUT => self.post(m).map(|()| self.plan_checkout(req))?.await,
            paths::PLAN_REFRESH => self.post(m).map(|()| self.plan_refresh(req))?.await,
            paths::PLAN_PLACES => self.post(m).map(|()| self.plan_places(req))?.await,
            paths::PLAN_SHARING => self.post(m).map(|()| self.plan_sharing(req))?.await,
            paths::PLAN_CANCEL => self.post(m).map(|()| self.plan_cancel(req))?.await,
            paths::PLAN_PORTAL => self.post(m).map(|()| self.plan_portal(req))?.await,
            paths::POLAR_WEBHOOK => self.post(m).map(|()| self.polar_webhook(req))?.await,
            paths::ME => match m {
                "GET" => {
                    let a = self.authenticate(req)?;
                    Ok(Response::json(
                        200,
                        &MeResponse {
                            user_id: a.user,
                            name: a.name,
                            email: a.email,
                        },
                    ))
                }
                _ => Err(method_not_allowed()),
            },
            paths::CODES => self.post(m).map(|()| self.code_create(req))?.await,
            paths::CODES_REMOVE => self.post(m).map(|()| self.code_remove(req))?.await,
            _ if p.starts_with(paths::CODES_PREFIX) => match m {
                "GET" => self.code_lookup(req).await,
                _ => Err(method_not_allowed()),
            },
            paths::WEB_LOGIN => match m {
                "GET" => self.web_login(req),
                _ => Err(method_not_allowed()),
            },
            paths::IDENTITY => self.post(m).map(|()| self.identity(req))?.await,
            paths::OWN_IDENTITY => self.post(m).map(|()| self.own_identity(req))?.await,
            paths::JWKS => match m {
                "GET" | "HEAD" => {
                    let mut r = Response::json(200, &self.config.jwks());
                    r.headers.retain(|(n, _)| n != "cache-control");
                    Ok(r.with_header("cache-control", "public, max-age=300")
                        .with_header("access-control-allow-origin", "*"))
                }
                _ => Err(method_not_allowed()),
            },
            LOGIN_PATH => match m {
                "GET" => self.oauth_start(req),
                _ => Err(method_not_allowed()),
            },
            CALLBACK_PATH => match m {
                "GET" => self.oauth_callback(req).await,
                _ => Err(method_not_allowed()),
            },
            LOGOUT_PATH => {
                self.post(m)?;
                let r = if self.web_origin(req).is_some() {
                    Response::json(200, &serde_json::json!({}))
                } else if self.same_origin(req) {
                    Response::redirect(303, paths::DEVICE_PAGE)
                } else {
                    return Err(Response::error(403, ErrorCode::Forbidden, "cross-origin logout"));
                };
                Ok(r.with_header(
                    "set-cookie",
                    set_cookie(self.config.session_cookie(), "", 0, self.config.secure_cookies()),
                ))
            }
            _ if p.starts_with(paths::JOIN_PREFIX) => match m {
                "GET" | "HEAD" => self.join_page(p),
                _ => Err(method_not_allowed()),
            },
            _ if p.starts_with(paths::WS_PREFIX) => {
                self.admit_checks(req).await?;
                Err(
                    Response::error(426, ErrorCode::BadRequest, "this route upgrades to a WebSocket")
                        .with_header("upgrade", "websocket"),
                )
            }
            _ => Err(not_found()),
        }
    }

    fn post(&self, m: &str) -> Result<(), Response> {
        if m == "POST" {
            Ok(())
        } else {
            Err(method_not_allowed())
        }
    }

    // -------------------------------------------------------------------------------------------
    // Device login, the client side (JSON)

    async fn device_start(&self, req: &Request) -> Result<Response, Response> {
        let now = self.now_ms();
        let ip = req.client_ip.clone().unwrap_or_else(|| "unknown".into());
        let lkey = limit_key("start-ip", &ip);
        let w: Option<Window> = self.get_json(&lkey).await?;
        if let Some(w) = w.filter(|w| w.blocks(limits::STARTS_PER_IP, now)) {
            return Err(Response::error(
                429,
                ErrorCode::Unavailable,
                "too many logins from this address; try later",
            )
            .with_header("retry-after", (w.end.saturating_sub(now) / 1000 + 1).to_string()));
        }
        let w = Window::take(w, now);
        self.put_json(&lkey, &w, Some(w.end)).await?;

        let secret = b64url(&self.random_bytes::<32>()?);
        for _ in 0..4 {
            let Some(user_code) = user_code_from(&self.random_bytes::<32>()?) else {
                continue;
            };
            let rec = DeviceRecord {
                user_code: user_code.clone(),
                secret_hash: crate::device::secret_hash(&secret),
                created_at: now,
                expires_at: now + DEVICE_CODE_TTL_SECS * 1000,
                interval_ms: DEVICE_POLL_INTERVAL_SECS * 1000,
                last_poll: None,
                ip: req.client_ip.clone(),
                status: DeviceStatus::Pending,
                account: None,
            };
            let v = serde_json::to_string(&rec)
                .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot encode a record"))?;
            match self
                .storage
                .put_if_absent(&record_key(&user_code), v, Some(rec.expires_at))
                .await
            {
                Ok(true) => {
                    let shown = format_user_code(&user_code);
                    return Ok(Response::json(
                        200,
                        &DeviceStartResponse {
                            device_code: format!("{user_code}.{secret}"),
                            verification_uri: format!(
                                "{}{}?code={shown}",
                                self.config.issuer,
                                paths::DEVICE_PAGE
                            ),
                            user_code: shown,
                            interval: DEVICE_POLL_INTERVAL_SECS,
                        },
                    ));
                }
                Ok(false) => continue,
                Err(e) => return Err(unavailable(&e)),
            }
        }
        Err(Response::error(
            503,
            ErrorCode::Unavailable,
            "no free user code; try again",
        ))
    }

    async fn device_poll(&self, req: &Request) -> Result<Response, Response> {
        let body: DevicePollRequest = json_body(req)?;
        let gone = || Response::error(400, ErrorCode::TokenExpired, "unknown or expired device code");
        let (user_code, secret) = split_device_code(&body.device_code)
            .ok_or_else(|| Response::error(400, ErrorCode::BadRequest, "malformed device code"))?;
        let now = self.now_ms();
        let key = record_key(&user_code);
        let mut rec: DeviceRecord = self.get_json(&key).await?.ok_or_else(gone)?;
        // A wrong secret changes nothing, not even the real client's poll timing.
        if !rec.secret_matches(secret) || rec.expires_at <= now {
            return Err(gone());
        }
        match rec.status {
            DeviceStatus::Pending => {
                let too_fast = rec
                    .last_poll
                    .is_some_and(|last| now.saturating_sub(last) + POLL_SLACK_MS < rec.interval_ms);
                rec.last_poll = Some(now);
                if too_fast {
                    rec.interval_ms += SLOW_DOWN_SECS * 1000;
                }
                self.put_json(&key, &rec, Some(rec.expires_at)).await?;
                if too_fast {
                    return Err(Response::error(
                        429,
                        ErrorCode::Unavailable,
                        &format!("slow_down: poll at most every {} s", rec.interval_ms / 1000),
                    )
                    .with_header("retry-after", (rec.interval_ms / 1000).to_string()));
                }
                Ok(Response::json(
                    200,
                    &DevicePollResponse::Pending { pending: true },
                ))
            }
            DeviceStatus::Denied => {
                self.storage.delete(&key).await.map_err(|e| unavailable(&e))?;
                Err(Response::error(
                    403,
                    ErrorCode::Forbidden,
                    "the login was denied in the browser",
                ))
            }
            DeviceStatus::Approved => {
                // Delete first: the outcome is handed out once.
                self.storage.delete(&key).await.map_err(|e| unavailable(&e))?;
                let account = rec.account.ok_or_else(gone)?;
                if account.user.as_str().starts_with(crate::auth::DEV_ACCOUNT_PREFIX)
                    && !self.config.dev_login
                {
                    return Err(Response::error(403, ErrorCode::Forbidden, "dev accounts are off"));
                }
                let token = issue_session(&self.config, &account, false, self.now_secs())
                    .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the session"))?;
                self.count(req, Kind::Device, &account.user, |e| e.client = "computer")
                    .await;
                Ok(Response::json(
                    200,
                    &DevicePollResponse::Done { session_token: token },
                ))
            }
        }
    }

    /// Keeps the address of somebody who just logged in from a page that said so ([`contacts`]), when
    /// this relay keeps addresses at all. Never a reason to fail the login: what a storage error loses
    /// here, the next login brings.
    async fn keep_contact(&self, req: &Request, account: &Account) {
        let Some(cfg) = &self.config.contacts else {
            return;
        };
        let id = contacts::contact_id(account.user.as_str());
        if account.email.is_empty() || cfg.forget.contains(&id) {
            return;
        }
        let c = contacts::Contact {
            email: account.email.clone(),
            name: account.name.clone(),
            language: contacts::language_of(req.header_value("accept-language")).into(),
            country: contacts::country_of(req.header_value("cf-ipcountry")),
            since: day_of(self.now_ms()),
        };
        let _ = contacts::keep(&self.storage, &id, c).await;
    }

    // -------------------------------------------------------------------------------------------
    // Device login, the browser side

    fn login_page(&self, req: &Request, return_to: &str, status: u16, error: Option<&str>) -> Response {
        let notice = self.config.contacts.as_ref().map(|c| {
            (
                contacts::language_of(req.header_value("accept-language")),
                c.privacy_url.as_str(),
            )
        });
        let page = Response::html(
            status,
            pages::login(
                return_to,
                self.config.google.is_some(),
                self.config.dev_login,
                error,
                notice,
            ),
        );
        // The form's answer goes on to the web app, which a browser allows only when the page names it.
        let origins = &self.config.web_origins;
        let web = origins.iter().find(|o| return_to.starts_with(o.as_str()));
        web.map_or(page.clone(), |o| page.with_form_target(o))
    }

    async fn wrong_code_limits(&self, account: &Account, ip: &str) -> Result<Option<u64>, Response> {
        let now = self.now_ms();
        let mut blocked = None;
        for (kind, key, max) in [
            (
                "code-account",
                account.user.as_str(),
                limits::WRONG_CODES_PER_ACCOUNT,
            ),
            ("code-ip", ip, limits::WRONG_CODES_PER_IP),
        ] {
            let w: Option<Window> = self.get_json(&limit_key(kind, key)).await?;
            if let Some(w) = w.filter(|w| w.blocks(max, now)) {
                blocked = Some(blocked.map_or(w.end, |b: u64| b.max(w.end)));
            }
        }
        Ok(blocked)
    }

    async fn count_wrong_code(&self, account: &Account, ip: &str) -> Result<(), Response> {
        let now = self.now_ms();
        for (kind, key) in [("code-account", account.user.as_str()), ("code-ip", ip)] {
            let k = limit_key(kind, key);
            let w = Window::take(self.get_json(&k).await?, now);
            self.put_json(&k, &w, Some(w.end)).await?;
        }
        Ok(())
    }

    /// The pending, unexpired login of a typed code, counting a miss against the limits.
    async fn lookup_pending(
        &self,
        account: &Account,
        ip: &str,
        typed: &str,
    ) -> Result<Result<DeviceRecord, Response>, Response> {
        let now = self.now_ms();
        // Checked before the lookup, so a blocked account or address learns nothing about any code.
        if let Some(end) = self.wrong_code_limits(account, ip).await? {
            let minutes = end.saturating_sub(now).div_ceil(60_000).max(1);
            let msg = format!("Too many wrong codes. Try again in {minutes} minute(s).");
            return Ok(Err(Response::html(
                429,
                pages::code_form(account, Some(&msg), ""),
            )));
        }
        let found = match normalize_user_code(typed) {
            Some(code) => self
                .get_json::<DeviceRecord>(&record_key(&code))
                .await?
                .filter(|r| r.status == DeviceStatus::Pending && r.expires_at > now),
            None => None,
        };
        match found {
            Some(r) => Ok(Ok(r)),
            None => {
                self.count_wrong_code(account, ip).await?;
                Ok(Err(Response::html(
                    400,
                    pages::code_form(account, Some("That code is wrong or has expired."), typed),
                )))
            }
        }
    }

    async fn device_page(&self, req: &Request) -> Result<Response, Response> {
        let typed = req.query_param("code").filter(|c| !c.is_empty());
        let Some(account) = self.browser_account(req) else {
            let back = match typed.as_deref().and_then(normalize_user_code) {
                Some(c) => format!("{}?code={}", paths::DEVICE_PAGE, format_user_code(&c)),
                None => paths::DEVICE_PAGE.to_string(),
            };
            return Ok(self.login_page(req, &back, 200, None));
        };
        let Some(typed) = typed else {
            return Ok(Response::html(200, pages::code_form(&account, None, "")));
        };
        let ip = req.client_ip.clone().unwrap_or_else(|| "unknown".into());
        let rec = match self.lookup_pending(&account, &ip, &typed).await? {
            Ok(r) => r,
            Err(page) => return Ok(page),
        };
        let minutes = self.now_ms().saturating_sub(rec.created_at) / 60_000;
        Ok(Response::html(
            200,
            pages::confirm(
                &account,
                &format_user_code(&rec.user_code),
                &rec.user_code,
                rec.ip.as_deref(),
                minutes,
            ),
        ))
    }

    async fn device_form(&self, req: &Request) -> Result<Response, Response> {
        if !self.same_origin(req) {
            return Err(Response::html(
                403,
                pages::message(
                    "Cannot continue",
                    "This form must be sent from the relay's own page.",
                ),
            ));
        }
        let form = form_body(req)?;
        let Some(account) = self.browser_account(req) else {
            return Ok(self.login_page(req, paths::DEVICE_PAGE, 401, Some("Log in again first.")));
        };
        let ip = req.client_ip.clone().unwrap_or_else(|| "unknown".into());
        let typed = field(&form, "code").unwrap_or("");
        let mut rec = match self.lookup_pending(&account, &ip, typed).await? {
            Ok(r) => r,
            Err(page) => return Ok(page),
        };
        let status = match field(&form, "decision") {
            Some("allow") => DeviceStatus::Approved,
            Some("deny") => DeviceStatus::Denied,
            _ => {
                return Err(Response::html(
                    400,
                    pages::message("Cannot continue", "Unknown decision."),
                ));
            }
        };
        // The screen named an account; the decision must come from that same account.
        if field(&form, "account") != Some(account.user.as_str()) {
            return Err(Response::html(
                409,
                pages::code_form(&account, Some("You switched accounts; enter the code again."), ""),
            ));
        }
        rec.status = status;
        if status == DeviceStatus::Approved {
            rec.account = Some(account);
        }
        self.put_json(&record_key(&rec.user_code), &rec, Some(rec.expires_at))
            .await?;
        Ok(Response::html(
            200,
            if status == DeviceStatus::Approved {
                pages::message(
                    "Device connected",
                    "You can close this page and go back to smurg.",
                )
            } else {
                pages::message(
                    "Login denied",
                    "The device was not connected. You can close this page.",
                )
            },
        ))
    }

    // -------------------------------------------------------------------------------------------
    // Dev login

    async fn dev_login(&self, req: &Request) -> Result<Response, Response> {
        let body: DevLoginRequest = json_body(req)?;
        let account = dev_account(&body.name, &body.email).ok_or_else(|| {
            Response::error(400, ErrorCode::BadRequest, "email must be a plain ASCII address")
        })?;
        let token = issue_session(&self.config, &account, false, self.now_secs())
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the session"))?;
        self.count(req, Kind::Login, &account.user, |e| e.detail = "dev")
            .await;
        Ok(Response::json(
            200,
            &SessionTokenResponse { session_token: token },
        ))
    }

    fn session_cookie_for(&self, account: &Account) -> Result<String, Response> {
        let token = issue_session(&self.config, account, true, self.now_secs())
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the session"))?;
        Ok(set_cookie(
            self.config.session_cookie(),
            &token,
            SESSION_TOKEN_TTL_SECS,
            self.config.secure_cookies(),
        ))
    }

    async fn dev_form(&self, req: &Request) -> Result<Response, Response> {
        if !self.same_origin(req) {
            return Err(Response::html(
                403,
                pages::message(
                    "Cannot continue",
                    "This form must be sent from the relay's own page.",
                ),
            ));
        }
        let form = form_body(req)?;
        let return_to = self
            .return_to(field(&form, "return_to"))
            .ok_or_else(|| Response::html(400, pages::message("Cannot log in", "Bad return address.")))?;
        let Some(account) = dev_account(
            field(&form, "name").unwrap_or(""),
            field(&form, "email").unwrap_or(""),
        ) else {
            return Ok(self.login_page(req, &return_to, 400, Some("Enter a plain ASCII email address.")));
        };
        let cookie = self.session_cookie_for(&account)?;
        self.count(req, Kind::Login, &account.user, |e| e.detail = "dev")
            .await;
        // The dev form is only on the login page, which says it.
        self.keep_contact(req, &account).await;
        Ok(Response::redirect(303, &return_to).with_header("set-cookie", cookie))
    }

    /// Where a login may go back to: a path on this relay ([`safe_return_to`]) or a page of the web app.
    fn return_to(&self, raw: Option<&str>) -> Option<String> {
        let web = raw.filter(|r| {
            r.len() <= 2048
                && !r.contains('\\')
                && !r.chars().any(|c| c.is_control() || c.is_whitespace())
                && self.config.web_origins.iter().any(|o| {
                    r.strip_prefix(o.as_str())
                        .is_some_and(|p| p.is_empty() || p.starts_with('/'))
                })
        });
        match web {
            Some(w) => Some(w.to_string()),
            None => safe_return_to(raw),
        }
    }

    /// A checked [`Relay::return_to`] as a whole address.
    fn absolute(&self, return_to: &str) -> String {
        if return_to.starts_with('/') {
            format!("{}{return_to}", self.config.issuer)
        } else {
            return_to.to_string()
        }
    }

    /// `GET /auth/web`: the login of the web app. With only Google configured it goes straight there.
    fn web_login(&self, req: &Request) -> Result<Response, Response> {
        let return_to = self
            .return_to(req.query_param("return_to").as_deref())
            .ok_or_else(|| Response::html(400, pages::message("Cannot log in", "Bad return address.")))?;
        if self.config.google.is_some() && !self.config.dev_login {
            return self.oauth_start(req);
        }
        Ok(self.login_page(req, &return_to, 200, None))
    }

    // -------------------------------------------------------------------------------------------
    // Workspace codes

    /// Counts one event of `kind` for the account, refusing it when the window is full.
    async fn account_limit(
        &self,
        account: &Account,
        kind: &str,
        max: u32,
        message: &str,
    ) -> Result<(), Response> {
        let now = self.now_ms();
        let k = limit_key(kind, account.user.as_str());
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(max, now)) {
            return Err(too_many(&w, now, message));
        }
        let w = Window::take(w, now);
        self.put_json(&k, &w, Some(w.end)).await
    }

    /// The workspace must be claimed by the caller's account.
    async fn own_claim(&self, account: &Account, workspace: &WorkspaceId) -> Result<(), Response> {
        match self.claim_owner(workspace).await {
            Ok(Some(o)) if o == account.user => Ok(()),
            Ok(Some(_)) => Err(Response::error(
                403,
                ErrorCode::Forbidden,
                "the workspace is claimed by another account",
            )),
            Ok(None) => Err(Response::error(
                404,
                ErrorCode::NoWorkspace,
                "the workspace is not claimed",
            )),
            Err(e) => Err(unavailable(&e)),
        }
    }

    async fn delete(&self, key: &str) -> Result<(), Response> {
        self.storage.delete(key).await.map_err(|e| unavailable(&e))
    }

    async fn drop_code(&self, workspace: &WorkspaceId) -> Result<(), Response> {
        if let Some(old) = self.get_json::<String>(&code_of_key(workspace)).await? {
            self.delete(&code_key(&old)).await?;
            self.delete(&code_of_key(workspace)).await?;
        }
        Ok(())
    }

    async fn code_create(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let body: CodeCreateRequest = json_body(req)?;
        let bad = |m: &str| Response::error(400, ErrorCode::BadRequest, m);
        if body.link.len() > MAX_LINK_BYTES {
            return Err(bad("the link is too long"));
        }
        let invite = Invite::parse(&body.link).map_err(|_| bad("not an invite link"))?;
        if !body.link.starts_with(&format!("{}/", self.config.issuer)) {
            return Err(bad("the link is for another relay"));
        }
        self.own_claim(&account, &invite.workspace_id).await?;
        self.account_limit(
            &account,
            "codes-account",
            account_limits::CODES_PER_ACCOUNT,
            "too many new codes for this account; try later",
        )
        .await?;
        self.drop_code(&invite.workspace_id).await?;
        let rec = CodeRecord {
            workspace_id: invite.workspace_id,
            link: body.link,
            created_at: self.now_ms(),
        };
        let v = serde_json::to_string(&rec)
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot encode a record"))?;
        for _ in 0..4 {
            let Some(code) = user_code_from(&self.random_bytes::<32>()?) else {
                continue;
            };
            let stored = self
                .storage
                .put_if_absent(&code_key(&code), v.clone(), None)
                .await
                .map_err(|e| unavailable(&e))?;
            if stored {
                self.put_json(&code_of_key(&rec.workspace_id), &code, None)
                    .await?;
                self.count(req, Kind::Code, &account.user, |e| {
                    e.workspace = subject("workspace", &rec.workspace_id.to_string());
                })
                .await;
                return Ok(Response::json(
                    200,
                    &CodeCreateResponse {
                        code: format_user_code(&code),
                        page: self.config.web_origins.first().cloned(),
                    },
                ));
            }
        }
        Err(Response::error(
            503,
            ErrorCode::Unavailable,
            "no free code; try again",
        ))
    }

    async fn code_remove(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let body: CodeRemoveRequest = json_body(req)?;
        self.own_claim(&account, &body.workspace_id).await?;
        self.drop_code(&body.workspace_id).await?;
        Ok(Response::json(200, &serde_json::json!({})))
    }

    /// `GET /api/codes/<typed>`: the invite link of a code, or of the workspace with that id. Wrong
    /// ones count against the account; a blocked account learns nothing about any code.
    async fn code_lookup(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let now = self.now_ms();
        let k = limit_key("wrong-code-account", account.user.as_str());
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(account_limits::WRONG_WORKSPACE_CODES_PER_ACCOUNT, now)) {
            return Err(too_many(&w, now, "too many wrong codes; try later"));
        }
        let typed = percent_decode(req.path.strip_prefix(paths::CODES_PREFIX).unwrap_or(""));
        let code = match typed.trim().parse::<WorkspaceId>() {
            Ok(ws) => self.get_json::<String>(&code_of_key(&ws)).await?,
            Err(_) => normalize_user_code(&typed),
        };
        let rec = match code {
            Some(c) => self.get_json::<CodeRecord>(&code_key(&c)).await?,
            None => None,
        };
        let Some(rec) = rec else {
            let w = Window::take(w, now);
            self.put_json(&k, &w, Some(w.end)).await?;
            return Err(Response::error(
                404,
                ErrorCode::NotFound,
                "no workspace has that code",
            ));
        };
        self.count(req, Kind::Join, &account.user, |e| {
            e.workspace = subject("workspace", &rec.workspace_id.to_string());
        })
        .await;
        Ok(Response::json(
            200,
            &CodeLookupResponse {
                workspace_id: rec.workspace_id,
                link: rec.link,
            },
        ))
    }

    // -------------------------------------------------------------------------------------------
    // Workspaces and identity

    /// The account of a request about a workspace it must own, the claim, and the limit of such
    /// requests.
    async fn owner_of(&self, req: &Request, ws: &WorkspaceId) -> Result<(Account, ClaimRecord), Response> {
        let account = self.authenticate(req)?;
        let now = self.now_ms();
        let k = limit_key("report", account.user.as_str());
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(account_limits::REPORTS_PER_ACCOUNT, now)) {
            return Err(too_many(&w, now, "too many reports; try later"));
        }
        let w = Window::take(w, now);
        self.put_json(&k, &w, Some(w.end)).await?;
        let claim: ClaimRecord = self
            .get_json(&claim_key(ws))
            .await?
            .ok_or_else(|| Response::error(404, ErrorCode::NoWorkspace, "the workspace is not claimed"))?;
        if claim.owner_user != account.user {
            return Err(Response::error(
                403,
                ErrorCode::Forbidden,
                "only the workspace's owner does this",
            ));
        }
        Ok((account, claim))
    }

    /// `POST /api/workspaces/members`: who the members of a workspace are, or that it was deleted.
    async fn members(&self, req: &Request) -> Result<Response, Response> {
        let rep: MembersReport = json_body(req)?;
        let plain = |m: &String| m.len() == 32 && m.bytes().all(|b| b.is_ascii_hexdigit());
        if rep.members.len() > MAX_MEMBERS || !rep.members.iter().all(plain) {
            return Err(Response::error(400, ErrorCode::BadRequest, "bad list of members"));
        }
        let (account, claim) = self.owner_of(req, &rep.workspace_id).await?;
        if rep.ended {
            if claim.ended_at.is_none() || claim.counted {
                self.give_back(&account.user, &rep.workspace_id).await?;
            }
            if self.config.plan.is_none() {
                plan::forget(&self.storage, &account.user, &rep.workspace_id)
                    .await
                    .map_err(|e| unavailable(&e))?;
            }
        }
        // A relay without a plan keeps no list.
        let Some(cfg) = &self.config.plan else {
            return Ok(Response::json(
                200,
                &MembersReportResponse { sharing: !rep.ended },
            ));
        };
        let done = plan::report(
            &self.storage,
            cfg,
            &account.user,
            claim.created_at,
            &rep,
            self.now_ms(),
        )
        .await
        .map_err(|e| unavailable(&e))?
        .ok_or_else(|| {
            Response::error(
                409,
                ErrorCode::StaleRoster,
                "the relay has a newer list of this workspace's members",
            )
        })?;
        let mut r = Response::json(
            200,
            &MembersReportResponse {
                sharing: done.sharing,
            },
        );
        r.rooms = done.rooms;
        self.keep_plan_address(req, &account).await;
        if done.trial {
            self.count_plan(&plan::plan_id(&account.user), &["trial"]);
        }
        Ok(r)
    }

    // -------------------------------------------------------------------------------------------
    // The subscription. Only a page of the web app gets here: what costs money is a person's click, and
    // no program with a computer's login can do it.

    fn count_plan(&self, id: &str, what: &[&'static str]) {
        if let Some(stats) = &self.stats {
            for w in what {
                let mut e = Event::new(Kind::Plan, id.to_string());
                e.detail = w;
                stats.record(&e);
            }
        }
    }

    /// The payment service, on a relay that has one.
    fn billing(&self) -> Option<Billing<'_>> {
        let c = self.config.billing.as_ref()?;
        Some(Billing {
            api: self.payments.as_deref()?,
            product: &c.product,
        })
    }

    async fn plan_view(&self, user: &UserId) -> Result<Response, Response> {
        let mut v = plan::view(&self.storage, self.config.plan.as_ref(), user, self.now_ms())
            .await
            .map_err(|e| unavailable(&e))?;
        v.can_pay = self.billing().is_some() && !matches!(v.state, PlanState::None | PlanState::Later);
        if v.can_pay && !self.page().is_empty() {
            v.page = Some(format!("{}/?plan", self.page()));
        }
        Ok(Response::json(200, &v))
    }

    /// The account of a page of the web app, within the limit of such requests.
    async fn payer(&self, req: &Request) -> Result<Account, Response> {
        let no = |why: &str| Response::error(401, ErrorCode::Unauthorized, why);
        // A computer's login in the place of the cookie is no person's click (nor is a cookie from before
        // the two were told apart).
        let account = self
            .web_origin(req)
            .and_then(|_| read_cookie(req.header_value("cookie"), self.config.session_cookie()))
            .and_then(|t| verify_login(&self.config, &t, self.now_secs()).ok())
            .ok_or_else(|| no("this needs a login on the web page"))
            .and_then(|(a, web)| {
                if web {
                    Ok(a)
                } else {
                    Err(no("log in on the web page again"))
                }
            })?;
        let now = self.now_ms();
        let k = limit_key("plan", account.user.as_str());
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(account_limits::PLAN_REQUESTS_PER_ACCOUNT, now)) {
            return Err(too_many(&w, now, "too many requests; try later"));
        }
        let w = Window::take(w, now);
        self.put_json(&k, &w, Some(w.end)).await?;
        Ok(account)
    }

    /// Keeps the address of an owner's login for the mails about the plan ([`crate::notices`]), when they
    /// share something and never logged in from a page that keeps it ([`Relay::keep_contact`]). What a
    /// storage error loses, the next report brings.
    async fn keep_plan_address(&self, req: &Request, account: &Account) {
        let Some(c) = &self.config.contacts else { return };
        if account.email.is_empty() || c.forget.contains(&contacts::contact_id(account.user.as_str())) {
            return;
        }
        let country = contacts::country_of(req.header_value("cf-ipcountry"));
        let to = plan::Address {
            email: account.email.clone(),
            language: contacts::language_in(&country).into(),
        };
        let _ = plan::keep_address(&self.storage, &plan::plan_id(&account.user), to).await;
    }

    /// The payment service: whoever has a subscription can look after it and end it, also when nothing is
    /// charged here (any more).
    fn cashier(&self) -> Result<Billing<'_>, Response> {
        self.billing()
            .ok_or_else(|| Response::error(404, ErrorCode::NotFound, "this relay takes no payments"))
    }

    /// The payment service, for an account that may buy something.
    fn seller(&self, user: &UserId) -> Result<Billing<'_>, Response> {
        let none = || Response::error(404, ErrorCode::NotFound, "this relay takes no payments");
        let plan = self.config.plan.as_ref().ok_or_else(none)?;
        if self.now_ms() < plan.starts_at || plan.free.contains(&plan::plan_id(user)) {
            return Err(Response::error(
                409,
                ErrorCode::Conflict,
                "there is nothing to pay",
            ));
        }
        self.billing().ok_or_else(none)
    }

    /// Writes down what the payment service said; answers the rooms to look at.
    async fn note_payment(
        &self,
        id: &str,
        s: Option<plan::Subscription>,
        asked: u64,
    ) -> Result<Vec<WorkspaceId>, Response> {
        let cfg = self.config.plan.as_ref();
        let p = plan::set_subscription(&self.storage, cfg, id, s, asked, self.now_ms())
            .await
            .map_err(|e| unavailable(&e))?;
        self.count_plan(id, &p.events);
        Ok(p.rooms)
    }

    /// The running subscription as the payment service has it now, and the rooms to look at.
    async fn running(
        &self,
        b: &Billing<'_>,
        id: &str,
    ) -> Result<(Option<plan::Subscription>, Vec<WorkspaceId>), Response> {
        let asked = self.now_ms();
        let s = b.current(id).await.map_err(|f| payment_error(&f))?;
        let rooms = self.note_payment(id, s.clone(), asked).await?;
        Ok((s.filter(plan::Subscription::live), rooms))
    }

    /// The first address of the web app: where people come back to.
    fn page(&self) -> &str {
        self.config.web_origins.first().map_or("", String::as_str)
    }

    /// `POST /api/plan/checkout`.
    async fn plan_checkout(&self, req: &Request) -> Result<Response, Response> {
        let body: CheckoutRequest = json_body(req)?;
        let account = self.payer(req).await?;
        let b = self.seller(&account.user)?;
        let id = plan::plan_id(&account.user);
        let (now_has, rooms) = self.running(&b, &id).await?;
        if now_has.is_some() {
            let mut r = Response::error(409, ErrorCode::Conflict, "there is a subscription already");
            r.rooms = rooms;
            return Err(r);
        }
        let shared = plan::record(&self.storage, &id)
            .await
            .map_err(|e| unavailable(&e))?
            .shared()
            .iter()
            .filter(|(_, p)| !p.off)
            .count();
        let places = body
            .places
            .unwrap_or_else(|| u32::try_from(shared).unwrap_or(u32::MAX))
            .clamp(price::INCLUDED, billing::MAX_PLACES);
        let page = self.page();
        let url = b
            .checkout(
                &id,
                &account.email,
                places,
                &format!("{page}/?plan=paid"),
                &format!("{page}/?plan"),
            )
            .await
            .map_err(|f| payment_error(&f))?;
        self.count_plan(&id, &["checkout"]);
        Ok(Response::json(200, &PageResponse { url }))
    }

    /// `POST /api/plan/refresh`: somebody is back from the payment page.
    async fn plan_refresh(&self, req: &Request) -> Result<Response, Response> {
        let account = self.payer(req).await?;
        let mut rooms = Vec::new();
        if let Ok(b) = self.cashier() {
            rooms = self.running(&b, &plan::plan_id(&account.user)).await?.1;
        }
        self.plan_view(&account.user).await.map(|r| with_rooms(r, rooms))
    }

    /// `POST /api/plan/places`.
    async fn plan_places(&self, req: &Request) -> Result<Response, Response> {
        let body: PlacesRequest = json_body(req)?;
        if !(price::INCLUDED..=billing::MAX_PLACES).contains(&body.places) {
            return Err(Response::error(
                400,
                ErrorCode::BadRequest,
                "not so many or so few",
            ));
        }
        let account = self.payer(req).await?;
        let b = self.seller(&account.user)?;
        let id = plan::plan_id(&account.user);
        let (now_has, mut rooms) = self.running(&b, &id).await?;
        let s =
            now_has.ok_or_else(|| Response::error(409, ErrorCode::Conflict, "there is no subscription"))?;
        if s.cancelled {
            let r = Response::error(
                409,
                ErrorCode::Conflict,
                "the subscription is cancelled: resume it first",
            );
            return Err(with_rooms(r, rooms));
        }
        if s.places != body.from {
            // Another tab was quicker: what the person agreed to is not what this would do now.
            let r = Response::error(409, ErrorCode::Conflict, "the plan has changed meanwhile");
            return Err(with_rooms(r, rooms));
        }
        if s.next_places.unwrap_or(s.places) != body.places {
            let asked = self.now_ms();
            let s = b
                .set_places(&s, body.places)
                .await
                .map_err(|f| with_rooms(payment_error(&f), rooms.clone()))?;
            rooms.extend(self.note_payment(&id, Some(s), asked).await?);
        }
        self.plan_view(&account.user).await.map(|r| with_rooms(r, rooms))
    }

    /// `POST /api/plan/cancel`.
    async fn plan_cancel(&self, req: &Request) -> Result<Response, Response> {
        let body: CancelRequest = json_body(req)?;
        let account = self.payer(req).await?;
        let b = self.cashier()?;
        let id = plan::plan_id(&account.user);
        let (now_has, mut rooms) = self.running(&b, &id).await?;
        let s =
            now_has.ok_or_else(|| Response::error(409, ErrorCode::Conflict, "there is no subscription"))?;
        if s.cancelled != body.cancel {
            let asked = self.now_ms();
            let s = b
                .set_cancelled(&s, body.cancel)
                .await
                .map_err(|f| with_rooms(payment_error(&f), rooms.clone()))?;
            rooms.extend(self.note_payment(&id, Some(s), asked).await?);
        }
        self.plan_view(&account.user).await.map(|r| with_rooms(r, rooms))
    }

    /// `POST /api/plan/portal`.
    async fn plan_portal(&self, req: &Request) -> Result<Response, Response> {
        let account = self.payer(req).await?;
        let b = self.cashier()?;
        let url = b
            .portal(&plan::plan_id(&account.user), &format!("{}/?plan", self.page()))
            .await
            .map_err(|f| payment_error(&f))?;
        Ok(Response::json(200, &PageResponse { url }))
    }

    /// `POST /api/plan/sharing`: also when the workspace's own machine is off.
    async fn plan_sharing(&self, req: &Request) -> Result<Response, Response> {
        let body: SharingRequest = json_body(req)?;
        let account = self.payer(req).await?;
        let cfg = self
            .config
            .plan
            .as_ref()
            .ok_or_else(|| Response::error(404, ErrorCode::NotFound, "this relay has no plan"))?;
        // Only the account's own list is looked at, so a workspace of somebody else changes nothing.
        let done = plan::set_sharing(
            &self.storage,
            cfg,
            &account.user,
            &body.workspace_id,
            body.on,
            self.now_ms(),
        )
        .await
        .map_err(|e| unavailable(&e))?;
        let r = Response::json(
            200,
            &PlaceResponse {
                granted: done.is_ok(),
                reason: done.as_ref().err().map(|r| (*r).to_string()),
            },
        );
        Ok(with_rooms(r, done.unwrap_or_default()))
    }

    /// `POST /api/polar/webhook`: only says that it is time to ask.
    async fn polar_webhook(&self, req: &Request) -> Result<Response, Response> {
        let (Some(c), Some(b)) = (&self.config.billing, self.billing()) else {
            return Err(not_found());
        };
        if req.body.len() > billing::MAX_WEBHOOK_BYTES {
            return Err(Response::error(
                413,
                ErrorCode::TooLarge,
                "request body too large",
            ));
        }
        let h = |n: &str| req.header_value(n).unwrap_or("");
        if !billing::webhook_is_genuine(
            &c.webhook_secret,
            h("webhook-id"),
            h("webhook-timestamp"),
            h("webhook-signature"),
            &req.body,
            self.now_secs(),
        ) {
            return Err(Response::error(
                403,
                ErrorCode::BadSignature,
                "the signature is wrong or old",
            ));
        }
        let mut rooms = Vec::new();
        if let Some(id) = billing::webhook_account(&req.body) {
            // Not answered with success while the service cannot be asked: then it says it again.
            rooms = self.running(&b, &id).await?.1;
        }
        Ok(with_rooms(Response::json(200, &serde_json::json!({})), rooms))
    }

    /// The owner deleted a workspace: its claim no longer counts. The claim says so first and says when
    /// the count is right, so that a request that fails between the two is made good by the next one.
    async fn give_back(&self, user: &UserId, ws: &WorkspaceId) -> Result<(), Response> {
        let key = claim_key(ws);
        let broken = || Response::error(500, ErrorCode::Internal, "cannot read or write a claim");
        let Some(raw) = self.storage.get(&key).await.map_err(|e| unavailable(&e))? else {
            return Ok(());
        };
        let mut claim: ClaimRecord = serde_json::from_str(&raw).map_err(|_| broken())?;
        let mut stored = raw;
        if claim.ended_at.is_none() {
            claim.ended_at = Some(self.now_ms());
            claim.counted = true;
            let v = serde_json::to_string(&claim).map_err(|_| broken())?;
            let first = self.storage.swap(&key, Some(stored), v.clone()).await;
            if !first.map_err(|e| unavailable(&e))? {
                return Ok(()); // another request does it
            }
            stored = v;
        }
        if !claim.counted {
            return Ok(());
        }
        let k = limit_key("claims", user.as_str());
        let c: ClaimCount = self.get_json(&k).await?.unwrap_or_default();
        let next = ClaimCount {
            count: c.count.saturating_sub(1),
        };
        self.put_json(&k, &next, None).await?;
        claim.counted = false;
        let v = serde_json::to_string(&claim).map_err(|_| broken())?;
        let done = self.storage.swap(&key, Some(stored), v).await;
        done.map(|_| ()).map_err(|e| unavailable(&e))
    }

    /// `POST /api/workspaces/place`: the owner's machine is about to let the first other account in.
    async fn place(&self, req: &Request) -> Result<Response, Response> {
        let body: PlaceRequest = json_body(req)?;
        let (account, _) = self.owner_of(req, &body.workspace_id).await?;
        let r = match &self.config.plan {
            None => Ok(()),
            Some(cfg) => plan::reserve(
                &self.storage,
                cfg,
                &account.user,
                &body.workspace_id,
                self.now_ms(),
            )
            .await
            .map_err(|e| unavailable(&e))?,
        };
        Ok(Response::json(
            200,
            &PlaceResponse {
                granted: r.is_ok(),
                reason: r.err().map(str::to_string),
            },
        ))
    }

    async fn claim(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let body: ClaimWorkspaceRequest = json_body(req)?;
        let ok = |account: Account, workspace_id| {
            Ok(Response::json(
                200,
                &ClaimWorkspaceResponse {
                    workspace_id,
                    owner_user: account.user,
                },
            ))
        };
        let taken = || {
            Response::error(
                409,
                ErrorCode::Conflict,
                "the workspace id is claimed by another account",
            )
        };
        match self.claim_owner(&body.workspace_id).await {
            Ok(Some(o)) if o == account.user => return ok(account, body.workspace_id),
            Ok(Some(_)) => return Err(taken()),
            Ok(None) => {}
            Err(e) => return Err(unavailable(&e)),
        }
        // The cap is checked and counted around the atomic claim; two claims racing at the cap may
        // both pass (at most a few over), which is fine for a limit against bulk claiming.
        let count_key = limit_key("claims", account.user.as_str());
        let count: ClaimCount = self.get_json(&count_key).await?.unwrap_or_default();
        if count.count >= account_limits::CLAIMS_PER_ACCOUNT {
            return Err(Response::error(
                403,
                ErrorCode::Forbidden,
                &format!(
                    "this account has claimed {} workspaces, the most this relay allows",
                    account_limits::CLAIMS_PER_ACCOUNT
                ),
            ));
        }
        let rec = ClaimRecord {
            owner_user: account.user.clone(),
            created_at: self.now_ms(),
            ended_at: None,
            counted: false,
        };
        let v = serde_json::to_string(&rec)
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot encode a record"))?;
        let stored = self
            .storage
            .put_if_absent(&claim_key(&body.workspace_id), v, None)
            .await
            .map_err(|e| unavailable(&e))?;
        if stored {
            let next = ClaimCount {
                count: count.count.saturating_add(1),
            };
            self.put_json(&count_key, &next, None).await?;
            self.count(req, Kind::Workspace, &account.user, |e| {
                e.workspace = subject("workspace", &body.workspace_id.to_string());
            })
            .await;
        } else {
            let owner = self
                .claim_owner(&body.workspace_id)
                .await
                .map_err(|e| unavailable(&e))?;
            if owner.as_ref() != Some(&account.user) {
                return Err(taken());
            }
        }
        ok(account, body.workspace_id)
    }

    async fn identity(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let body: IdentityRequest = json_body(req)?;
        match self.claim_owner(&body.workspace_id).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(Response::error(
                    404,
                    ErrorCode::NoWorkspace,
                    "the workspace is not claimed",
                ));
            }
            Err(e) => return Err(unavailable(&e)),
        }
        self.identity_limit(&account).await?;
        let token = issue_identity(
            &self.config,
            &account,
            &body.workspace_id,
            &body.machine_id,
            self.now_secs(),
        )
        .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the identity token"))?;
        Ok(Response::json(
            200,
            &IdentityResponse {
                identity_token: token,
            },
        ))
    }

    /// `POST /api/identity/own`: an identity token for the room of the caller's own computers. No claim
    /// is involved; it counts against the same window as `/api/identity`.
    async fn own_identity(&self, req: &Request) -> Result<Response, Response> {
        let account = self.authenticate(req)?;
        let body: OwnIdentityRequest = json_body(req)?;
        self.identity_limit(&account).await?;
        let token = issue_own_identity(&self.config, &account, &body.machine_id, self.now_secs())
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the identity token"))?;
        Ok(Response::json(
            200,
            &IdentityResponse {
                identity_token: token,
            },
        ))
    }

    /// Counts one identity token of `account` ([`account_limits::IDENTITY_TOKENS_PER_ACCOUNT`] per
    /// window, both kinds together).
    async fn identity_limit(&self, account: &Account) -> Result<(), Response> {
        let now = self.now_ms();
        let k = limit_key("identity-account", account.user.as_str());
        let w: Option<Window> = self.get_json(&k).await?;
        if let Some(w) = w.filter(|w| w.blocks(account_limits::IDENTITY_TOKENS_PER_ACCOUNT, now)) {
            return Err(too_many(
                &w,
                now,
                "too many identity tokens for this account; try later",
            ));
        }
        let w = Window::take(w, now);
        self.put_json(&k, &w, Some(w.end)).await
    }

    fn join_page(&self, path: &str) -> Result<Response, Response> {
        let id = path
            .strip_prefix(paths::JOIN_PREFIX)
            .and_then(|s| s.parse::<WorkspaceId>().ok())
            .ok_or_else(|| {
                Response::html(
                    404,
                    pages::message("Not found", "This is not a smurg invite link."),
                )
            })?;
        // The hosted page opens the link. Browsers keep the part after `#` (the secret) across a redirect
        // and never send it here.
        if let Some(web) = self.config.web_origins.first() {
            return Ok(Response::redirect(
                302,
                &format!("{web}{}{id}", paths::JOIN_PREFIX),
            ));
        }
        Ok(Response::html(200, pages::join(&id.to_string())))
    }

    // -------------------------------------------------------------------------------------------
    // Google OpenID Connect

    fn oauth_start(&self, req: &Request) -> Result<Response, Response> {
        let Some(google) = &self.config.google else {
            return Err(Response::html(
                503,
                pages::message("Cannot log in", "Google login is not configured."),
            ));
        };
        let return_to = self
            .return_to(req.query_param("return_to").as_deref())
            .ok_or_else(|| Response::html(400, pages::message("Cannot log in", "Bad return address.")))?;
        let tx = OAuthTx {
            iss: self.config.issuer.clone(),
            aud: OAUTH_TX_AUDIENCE.into(),
            exp: self.now_secs() + OAUTH_TX_TTL_SECS,
            state: b64url(&self.random_bytes::<32>()?),
            verifier: b64url(&self.random_bytes::<48>()?),
            nonce: b64url(&self.random_bytes::<32>()?),
            return_to,
            notice: req.query_param("notice").as_deref() == Some("1"),
        };
        let challenge = b64url(&Sha256::digest(tx.verifier.as_bytes()));
        let redirect_uri = format!("{}{CALLBACK_PATH}", self.config.issuer);
        let query = encode_urlencoded(&[
            ("client_id", &google.client_id),
            ("redirect_uri", &redirect_uri),
            ("response_type", "code"),
            ("scope", "openid email profile"),
            ("state", &tx.state),
            ("nonce", &tx.nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ]);
        let token = issue_tx(&self.config, &tx)
            .map_err(|_| Response::error(500, ErrorCode::Internal, "cannot sign the login"))?;
        Ok(
            Response::redirect(302, &format!("{}?{query}", google.authorize_url)).with_header(
                "set-cookie",
                set_cookie(
                    self.config.tx_cookie(),
                    &token,
                    OAUTH_TX_TTL_SECS,
                    self.config.secure_cookies(),
                ),
            ),
        )
    }

    async fn oauth_callback(&self, req: &Request) -> Result<Response, Response> {
        let clear = set_cookie(self.config.tx_cookie(), "", 0, self.config.secure_cookies());
        let failed = |status: u16, text: &str| {
            Response::html(status, pages::message("Cannot log in", text))
                .with_header("set-cookie", clear.clone())
        };
        let Some(google) = &self.config.google else {
            return Err(failed(503, "Google login is not configured."));
        };
        let tx = read_cookie(req.header_value("cookie"), self.config.tx_cookie())
            .and_then(|t| verify_tx(&self.config, &t, self.now_secs()).ok())
            .ok_or_else(|| failed(400, "The login timed out or is already done. Start again."))?;
        // The state check first: until it passes nothing proves this request belongs to our login.
        if !ct_eq_str(&req.query_param("state").unwrap_or_default(), &tx.state) {
            return Err(failed(400, "The login does not match this browser. Start again."));
        }
        if req.query_param("error").is_some() {
            return Err(failed(400, "The login was cancelled."));
        }
        let code = req
            .query_param("code")
            .filter(|c| !c.is_empty() && c.len() <= 2048)
            .ok_or_else(|| failed(400, "Google sent no authorization code."))?;
        let redirect_uri = format!("{}{CALLBACK_PATH}", self.config.issuer);
        let body = encode_urlencoded(&[
            ("client_id", &google.client_id),
            ("client_secret", &google.client_secret),
            ("code", &code),
            ("code_verifier", &tx.verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect_uri),
        ]);
        let out = OutboundRequest {
            url: google.token_url.clone(),
            headers: vec![
                ("accept".into(), "application/json".into()),
                ("content-type".into(), "application/x-www-form-urlencoded".into()),
            ],
            body,
        };
        let res = self
            .oidc
            .post_form(out)
            .await
            .map_err(|_| failed(502, "Google could not be reached. Try again."))?;
        let account = crate::oidc::account_from_token_response(google, &res, &tx.nonce, self.now_secs())
            .map_err(|_| failed(502, "Google's answer could not be verified."))?;
        let cookie = self.session_cookie_for(&account)?;
        self.count(req, Kind::Login, &account.user, |e| e.detail = "google")
            .await;
        if tx.notice {
            self.keep_contact(req, &account).await;
        }
        Ok(Response::redirect(303, &self.absolute(&tx.return_to))
            .with_header("set-cookie", clear)
            .with_header("set-cookie", cookie))
    }
}

/// Builds the account of a verified Google id token's claims (see [`crate::oidc`]).
pub(crate) fn google_account(sub: &str, name: Option<&str>, email: Option<&str>) -> Option<Account> {
    let user = UserId::new(format!("{GOOGLE_ACCOUNT_PREFIX}{sub}")).ok()?;
    let email = email.unwrap_or("").to_string();
    let fallback = if email.is_empty() {
        "Google user".to_string()
    } else {
        email.clone()
    };
    Some(Account {
        user,
        name: clean_name(name.unwrap_or(""), &fallback),
        email,
    })
}

/// The allowed clock difference for the id token (re-exported for [`crate::oidc`]).
pub(crate) const LEEWAY: u64 = CLOCK_LEEWAY_SECS;
