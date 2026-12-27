//! The relay account (sections 4 and 5): the device-code login (`login.start`, which the daemon then
//! polls by itself, and `login.wait`), the dev relay's login (`login.dev`), `login.logout`,
//! `credentials.json`, the relay's keys (JWKS, fetched and cached), claiming workspace ids, and
//! identity tokens.
//!
//! A session token is taken only after it verifies against the relay's JWKS with the session audience
//! and the relay's own issuer. A workspace made before the login has the placeholder account `local`;
//! at login the owner's machine signs a new roster version with the real account.

use crate::error::{ApiError, ApiResult};
use crate::net::{self, Origin};
use crate::state::Credentials;
use crate::{Daemon, Save, lock, util};
use smurg_proto::ErrorCode;
use smurg_proto::ids::WorkspaceId;
use smurg_proto::local::{
    Account, LoginDevParams, LoginPending, LoginResult, LoginStartParams, LoginStartResult, LoginWaitParams,
};
use smurg_proto::relay::{
    ClaimWorkspaceRequest, ClaimWorkspaceResponse, DEVICE_CODE_TTL_SECS, DevLoginRequest, DevicePollRequest,
    DevicePollResponse, DeviceStartResponse, IdentityRequest, IdentityResponse, Jwks, SESSION_AUDIENCE,
    SessionClaims, SessionTokenResponse, jwt_kid, jwt_verify_jwks, paths,
};
use smurg_proto::roster::{Roster, SignedRoster};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The relay used when none is given or configured.
pub const DEFAULT_RELAY: &str = "https://relay.smurg.ai";
/// The relay's keys are fetched again after this long.
const JWKS_TTL: Duration = Duration::from_secs(600);
/// A token with an unknown key id fetches the keys again at most this often.
const JWKS_REFRESH_MIN: Duration = Duration::from_secs(30);

/// The relay's keys, as last fetched.
pub(crate) struct JwksCache {
    origin: String,
    jwks: Jwks,
    fetched: Instant,
}

/// A login in progress at the same relay with at least this long left is answered again by
/// `login.start`.
const LOGIN_REUSE_MIN: Duration = Duration::from_secs(60);
/// How long `status` shows why a login failed.
const LOGIN_ERROR_SHOWN: Duration = Duration::from_secs(600);

/// A device-code login in progress.
#[derive(Clone)]
pub(crate) struct PendingLogin {
    origin: Origin,
    device_code: String,
    user_code: String,
    verification_uri: String,
    interval: Duration,
    expires: Instant,
    /// The relay confirmed the code and the daemon is storing the account: `login.start` answers this
    /// login again and `login.wait` waits for it, so nobody sees a gap with neither a login nor an
    /// account.
    finishing: bool,
}

/// The outcome of a finished device-code login: its device code and the account or the error.
type LoginOutcome = Option<(String, ApiResult<Account>)>;

/// Where the daemon's own poll of a device code puts its outcome; every `login.wait` watches it.
pub(crate) struct LoginDone(pub tokio::sync::watch::Sender<LoginOutcome>);

impl Default for LoginDone {
    fn default() -> Self {
        LoginDone(tokio::sync::watch::channel(None).0)
    }
}

fn cancelled() -> ApiError {
    ApiError::conflict("the login was cancelled")
}

pub(crate) fn now_secs() -> u64 {
    util::now_ms() / 1000
}

impl Daemon {
    fn relay_origin(&self, given: Option<&str>) -> ApiResult<Origin> {
        let text = given
            .map(str::to_string)
            .or_else(|| self.default_relay.clone())
            .unwrap_or_else(|| DEFAULT_RELAY.to_string());
        net::parse_origin(&text)
    }

    /// The logged-in account and its relay, or `not_logged_in`.
    pub(crate) fn credentials(&self) -> ApiResult<(Credentials, Origin)> {
        let c = self.state().credentials.clone().ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotLoggedIn,
                "this machine is not logged in at a relay: run `smurg login`",
            )
        })?;
        let o = net::parse_origin(&c.account.relay)?;
        Ok((c, o))
    }

    /// The relay's keys (from the cache unless `refresh` and the cache is older than the minimum).
    pub(crate) async fn jwks(&self, o: &Origin, refresh: bool) -> ApiResult<Jwks> {
        let mut cache = self.net.jwks.lock().await;
        if let Some(c) = cache.as_ref()
            && c.origin == o.origin
        {
            let age = c.fetched.elapsed();
            if age < JWKS_TTL && !(refresh && age >= JWKS_REFRESH_MIN) {
                return Ok(c.jwks.clone());
            }
        }
        let jwks: Jwks = net::get_json(o, paths::JWKS).await?;
        *cache = Some(JwksCache {
            origin: o.origin.clone(),
            jwks: jwks.clone(),
            fetched: Instant::now(),
        });
        Ok(jwks)
    }

    /// Verifies a token of the relay `o` with its JWKS, fetching the keys again once when the token
    /// names a key the cache does not have.
    pub(crate) async fn verify_relay_token<C: serde::de::DeserializeOwned>(
        &self,
        o: &Origin,
        token: &str,
        audience: &str,
    ) -> ApiResult<C> {
        let mut jwks = self.jwks(o, false).await?;
        if let Ok(Some(kid)) = jwt_kid(token)
            && jwks.find(&kid).is_none()
        {
            jwks = self.jwks(o, true).await?;
        }
        Ok(jwt_verify_jwks::<C>(token, &jwks, audience, now_secs())?)
    }

    /// `login.dev`.
    pub(crate) async fn login_dev(self: &Arc<Self>, p: LoginDevParams) -> ApiResult<LoginResult> {
        let o = self.relay_origin(p.relay.as_deref())?;
        let r: SessionTokenResponse = net::post_json(
            &o,
            paths::DEV_LOGIN,
            None,
            &DevLoginRequest {
                name: p.name,
                email: p.email,
            },
        )
        .await?;
        self.finish_login(&o, r.session_token).await
    }

    /// `login.start`: a login in progress at the same relay with more than a minute left is answered
    /// again (`reused`); otherwise a new code is asked for, and the daemon polls it by itself until it
    /// is confirmed, expires, is cancelled or replaced, or fails ([`Daemon::login_poll`]).
    pub(crate) async fn login_start(self: &Arc<Self>, p: LoginStartParams) -> ApiResult<LoginStartResult> {
        let o = self.relay_origin(p.relay.as_deref())?;
        // One start at a time: a second start waits and then reuses the code the first one stored.
        let _one = self.net.login_start.lock().await;
        if let Some(pl) = lock(&self.net.login).as_ref()
            && pl.origin == o
            && (pl.finishing || pl.expires > Instant::now() + LOGIN_REUSE_MIN)
        {
            return Ok(LoginStartResult {
                user_code: pl.user_code.clone(),
                verification_uri: pl.verification_uri.clone(),
                expires_in: pl.expires.saturating_duration_since(Instant::now()).as_secs(),
                reused: true,
            });
        }
        let r: DeviceStartResponse =
            net::post_json(&o, paths::DEVICE_START, None, &serde_json::json!({})).await?;
        let pending = PendingLogin {
            origin: o,
            device_code: r.device_code,
            user_code: r.user_code.clone(),
            verification_uri: r.verification_uri.clone(),
            interval: Duration::from_secs(r.interval.clamp(1, 60)),
            expires: Instant::now() + Duration::from_secs(DEVICE_CODE_TTL_SECS),
            finishing: false,
        };
        if let Some(old) = lock(&self.net.login).replace(pending.clone()) {
            self.login_finished(&old.device_code, Err(cancelled()));
        }
        lock(&self.net.login_error).take();
        let d = self.clone();
        tokio::spawn(async move { d.login_poll(pending).await });
        Ok(LoginStartResult {
            user_code: r.user_code,
            verification_uri: r.verification_uri,
            expires_in: DEVICE_CODE_TTL_SECS,
            reused: false,
        })
    }

    /// `login.cancel`: forgets the login in progress. A `login.wait` for it ends at once.
    pub(crate) fn login_cancel(&self) {
        if let Some(p) = lock(&self.net.login).take() {
            self.login_finished(&p.device_code, Err(cancelled()));
        }
        lock(&self.net.login_error).take();
    }

    /// True while `device_code` is the login in progress (not cancelled, not replaced by a new start).
    fn login_is(&self, device_code: &str) -> bool {
        lock(&self.net.login)
            .as_ref()
            .is_some_and(|p| p.device_code == device_code)
    }

    /// The outcome of the login with this device code, for every `login.wait` on it.
    fn login_finished(&self, device_code: &str, r: ApiResult<Account>) {
        self.net
            .login_done
            .0
            .send_replace(Some((device_code.to_string(), r)));
    }

    /// Records why a login failed (shown in `status` for 10 minutes) and ends its waiters.
    fn login_failed(&self, device_code: &str, e: ApiError) {
        *lock(&self.net.login_error) = Some((e.message.clone(), Instant::now()));
        self.login_finished(device_code, Err(e));
    }

    /// The login in progress, while its code can still be confirmed or while it is finishing.
    pub(crate) fn login_pending(&self) -> Option<LoginPending> {
        let g = lock(&self.net.login);
        let p = g.as_ref()?;
        let left = p.expires.saturating_duration_since(Instant::now());
        if left.is_zero() && !p.finishing {
            return None;
        }
        Some(LoginPending {
            relay: p.origin.origin.clone(),
            user_code: p.user_code.clone(),
            verification_uri: p.verification_uri.clone(),
            expires_in: left.as_secs(),
        })
    }

    /// Why the last login failed, for 10 minutes after it did.
    pub(crate) fn login_error(&self) -> Option<String> {
        let mut g = lock(&self.net.login_error);
        if g.as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= LOGIN_ERROR_SHOWN)
        {
            g.take();
        }
        g.as_ref().map(|(m, _)| m.clone())
    }

    /// Polls a device code until the login is done in the browser, the code expires, the login is
    /// cancelled or replaced, a permanent error comes, or the daemon stops. The outcome goes to
    /// [`room::Net::login_done`](crate::room::Net).
    async fn login_poll(self: Arc<Self>, pending: PendingLogin) {
        let mut interval = pending.interval;
        let mut stop = self.shutdown_rx();
        let dc = pending.device_code.clone();
        loop {
            if !self.login_is(&dc) || *stop.borrow() {
                return;
            }
            let r: ApiResult<DevicePollResponse> = net::post_json(
                &pending.origin,
                paths::DEVICE_POLL,
                None,
                &DevicePollRequest {
                    device_code: dc.clone(),
                },
            )
            .await;
            match r {
                Ok(DevicePollResponse::Done { session_token }) => {
                    // Cancelled (or replaced) while this poll was on its way: nobody is logged in.
                    // Otherwise the login stays in progress, marked finishing, until the account is
                    // stored or the login failed.
                    match lock(&self.net.login).as_mut() {
                        Some(p) if p.device_code == dc => p.finishing = true,
                        _ => return,
                    }
                    let delay = self.cfg.timings.login_finish_delay;
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    // The outcome goes out before the login is forgotten, so a `login.wait` that came
                    // in between finds it.
                    match self.finish_login(&pending.origin, session_token).await {
                        Ok(r) => self.login_finished(&dc, Ok(r.account)),
                        Err(e) => self.login_failed(&dc, e),
                    }
                    let mut g = lock(&self.net.login);
                    if g.as_ref().is_some_and(|p| p.device_code == dc) {
                        g.take();
                    }
                    return;
                }
                Ok(DevicePollResponse::Pending { .. }) => {}
                Err(e) if e.code == ErrorCode::Unavailable && e.message.contains("slow_down") => {
                    interval += Duration::from_secs(5);
                }
                Err(e) if e.code == ErrorCode::Unavailable || e.code == ErrorCode::Timeout => {}
                Err(e) => {
                    if self.login_is(&dc) {
                        lock(&self.net.login).take();
                        self.login_failed(&dc, e);
                    }
                    return;
                }
            }
            if Instant::now() + interval > pending.expires {
                if self.login_is(&dc) {
                    lock(&self.net.login).take();
                    self.login_failed(
                        &dc,
                        ApiError::new(
                            ErrorCode::Timeout,
                            "the login code expired before it was confirmed",
                        ),
                    );
                }
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = stop.changed() => return,
            }
        }
    }

    /// `login.wait`: waits until the login in progress is done (the daemon polls it by itself). With no
    /// login in progress and an account, it answers the account.
    ///
    /// Which login it waits for is settled here, before the answer's future runs: the caller runs that
    /// future on a task of its own, and a `login.cancel` that follows on the same connection must find
    /// this wait already waiting (it then ends with the cancel's error, not with "no login in progress").
    pub(crate) fn login_wait(
        self: &Arc<Self>,
        p: LoginWaitParams,
    ) -> impl Future<Output = ApiResult<LoginResult>> + Send + 'static {
        let mut rx = self.net.login_done.0.subscribe();
        let pending = lock(&self.net.login).clone();
        let account = self.state().credentials.as_ref().map(|c| c.account.clone());
        async move {
            let Some(pending) = pending else {
                return match account {
                    Some(account) => Ok(LoginResult { account }),
                    None => Err(ApiError::bad("no login in progress: run login.start first")),
                };
            };
            let timeout = Duration::from_secs(p.timeout_secs.unwrap_or(DEVICE_CODE_TTL_SECS).min(900));
            let dc = pending.device_code;
            let wait = async {
                loop {
                    if let Some((done, r)) = rx.borrow_and_update().as_ref()
                        && *done == dc
                    {
                        return r.clone();
                    }
                    if rx.changed().await.is_err() {
                        return Err(ApiError::unavailable("the daemon stops"));
                    }
                }
            };
            match tokio::time::timeout(timeout, wait).await {
                Ok(r) => r.map(|account| LoginResult { account }),
                Err(_) => Err(ApiError::new(
                    ErrorCode::Timeout,
                    "the login was not completed in time",
                )),
            }
        }
    }

    /// Verifies the session token, stores the credentials, moves owned local-only workspaces to the
    /// account, claims them, and starts the rooms.
    async fn finish_login(self: &Arc<Self>, o: &Origin, token: String) -> ApiResult<LoginResult> {
        let claims: SessionClaims = self.verify_relay_token(o, &token, SESSION_AUDIENCE).await?;
        if claims.iss != o.origin {
            return Err(ApiError::new(
                ErrorCode::TokenInvalid,
                "the session token was not issued by this relay",
            ));
        }
        let account = Account {
            user_id: claims.sub,
            name: claims.name,
            email: claims.email,
            relay: o.origin.clone(),
        };
        let creds = Credentials {
            account: account.clone(),
            session_token: token,
        };
        self.stop_rooms();
        self.persist
            .write_now(self.paths.credentials(), crate::state::json_bytes(&creds))
            .await?;
        self.state().credentials = Some(creds);
        self.adopt_account(&account)?;
        for ws in self.owned_workspaces() {
            if let Err(e) = self.claim_workspace(&ws).await {
                self.claim_failed(&ws, &e);
            }
        }
        self.start_rooms();
        let d = self.clone();
        tokio::spawn(async move { d.flush_ended().await });
        Ok(LoginResult { account })
    }

    /// `login.logout`: closes every room and forgets the account.
    pub(crate) async fn logout(&self) -> ApiResult<()> {
        self.stop_rooms();
        self.login_cancel();
        match tokio::fs::remove_file(self.paths().credentials()).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.state().credentials = None;
        Ok(())
    }

    /// The workspaces whose key this machine holds.
    pub(crate) fn owned_workspaces(&self) -> Vec<WorkspaceId> {
        self.state()
            .workspaces
            .values()
            .filter(|w| w.key.is_some())
            .map(|w| w.meta.id)
            .collect()
    }

    /// True when this machine holds the workspace key.
    pub(crate) fn owns(&self, ws: &WorkspaceId) -> bool {
        self.state().workspaces.get(ws).is_some_and(|w| w.key.is_some())
    }

    /// Replaces the placeholder account `local` by the real account in every roster this machine
    /// signs (a new roster version each).
    fn adopt_account(&self, account: &Account) -> ApiResult<()> {
        let local = crate::local_user();
        let mut st = self.state();
        let mut changed = Vec::new();
        for w in st.workspaces.values_mut() {
            let Some(key) = w.key.clone() else { continue };
            if w.roster.member(&local).is_none() || w.roster.member(&account.user_id).is_some() {
                continue;
            }
            let mut r: Roster = w.roster.clone();
            for m in &mut r.members {
                if m.user_id == local {
                    m.user_id = account.user_id.clone();
                    m.name = account.name.clone();
                    m.email = account.email.clone();
                }
            }
            for m in &mut r.machines {
                if m.user_id == local {
                    m.user_id = account.user_id.clone();
                }
            }
            r.version += 1;
            r.issued_at = util::now_ms();
            let signed = SignedRoster::sign(&r, &key)?;
            w.roster = r;
            w.signed = signed;
            if w.meta.relay.is_none() {
                w.meta.relay = Some(account.relay.clone());
                self.save(w, Save::Meta);
            }
            self.save(w, Save::Roster);
            changed.push(w.meta.id);
        }
        drop(st);
        for ws in changed {
            self.publish_roster(&ws);
        }
        Ok(())
    }

    /// Claims a workspace id at the relay for this account (`409` when another account holds it).
    pub(crate) async fn claim_workspace(&self, ws: &WorkspaceId) -> ApiResult<()> {
        let (c, o) = self.credentials()?;
        let r: ClaimWorkspaceResponse = net::post_json(
            &o,
            paths::WORKSPACES,
            Some(&c.session_token),
            &ClaimWorkspaceRequest { workspace_id: *ws },
        )
        .await?;
        if r.owner_user != c.account.user_id {
            return Err(ApiError::conflict(
                "the workspace id is claimed by another account",
            ));
        }
        self.clear_problem(ws, "the relay did not register");
        Ok(())
    }

    /// An identity token for this machine in a workspace.
    pub(crate) async fn identity_token(&self, ws: &WorkspaceId) -> ApiResult<String> {
        let (c, o) = self.credentials()?;
        let r: IdentityResponse = net::post_json(
            &o,
            paths::IDENTITY,
            Some(&c.session_token),
            &IdentityRequest {
                workspace_id: *ws,
                machine_id: self.machine_id(),
            },
        )
        .await?;
        Ok(r.identity_token)
    }
}
