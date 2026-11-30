//! The relay account (sections 4 and 5): the device-code login (`login.start`, `login.wait`), the dev
//! relay's login (`login.dev`), `login.logout`, `credentials.json`, the relay's keys (JWKS, fetched and
//! cached), claiming workspace ids, and identity tokens.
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
    Account, LoginDevParams, LoginResult, LoginStartParams, LoginStartResult, LoginWaitParams,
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

/// A device-code login in progress.
#[derive(Clone)]
pub(crate) struct PendingLogin {
    origin: Origin,
    device_code: String,
    interval: Duration,
    expires: Instant,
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

    /// `login.start`.
    pub(crate) async fn login_start(&self, p: LoginStartParams) -> ApiResult<LoginStartResult> {
        let o = self.relay_origin(p.relay.as_deref())?;
        let r: DeviceStartResponse =
            net::post_json(&o, paths::DEVICE_START, None, &serde_json::json!({})).await?;
        *lock(&self.net.login) = Some(PendingLogin {
            origin: o,
            device_code: r.device_code,
            interval: Duration::from_secs(r.interval.clamp(1, 60)),
            expires: Instant::now() + Duration::from_secs(DEVICE_CODE_TTL_SECS),
        });
        Ok(LoginStartResult {
            user_code: r.user_code,
            verification_uri: r.verification_uri,
            expires_in: DEVICE_CODE_TTL_SECS,
        })
    }

    /// `login.cancel`: forgets the login in progress. A `login.wait` for it ends at its next step.
    pub(crate) fn login_cancel(&self) {
        lock(&self.net.login).take();
    }

    /// True while `device_code` is the login in progress (not cancelled, not replaced by a new start).
    fn login_is(&self, device_code: &str) -> bool {
        lock(&self.net.login)
            .as_ref()
            .is_some_and(|p| p.device_code == device_code)
    }

    /// `login.wait`: polls the device code until the login is done in the browser.
    pub(crate) async fn login_wait(self: &Arc<Self>, p: LoginWaitParams) -> ApiResult<LoginResult> {
        let pending = lock(&self.net.login)
            .clone()
            .ok_or_else(|| ApiError::bad("no login in progress: run login.start first"))?;
        let deadline =
            Instant::now() + Duration::from_secs(p.timeout_secs.unwrap_or(DEVICE_CODE_TTL_SECS).min(900));
        let deadline = deadline.min(pending.expires);
        let mut interval = pending.interval;
        let cancelled = || ApiError::conflict("the login was cancelled");
        loop {
            if !self.login_is(&pending.device_code) {
                return Err(cancelled());
            }
            let r: ApiResult<DevicePollResponse> = net::post_json(
                &pending.origin,
                paths::DEVICE_POLL,
                None,
                &DevicePollRequest {
                    device_code: pending.device_code.clone(),
                },
            )
            .await;
            match r {
                Ok(DevicePollResponse::Done { session_token }) => {
                    // Cancelled (or replaced) while this poll was on its way: nobody is logged in.
                    if !self.login_is(&pending.device_code) {
                        return Err(cancelled());
                    }
                    lock(&self.net.login).take();
                    return self.finish_login(&pending.origin, session_token).await;
                }
                Ok(DevicePollResponse::Pending { .. }) => {}
                Err(e) if e.code == ErrorCode::Unavailable && e.message.contains("slow_down") => {
                    interval += Duration::from_secs(5);
                }
                Err(e) if e.code == ErrorCode::Unavailable || e.code == ErrorCode::Timeout => {}
                Err(e) => {
                    if self.login_is(&pending.device_code) {
                        lock(&self.net.login).take();
                    }
                    return Err(e);
                }
            }
            if Instant::now() + interval > deadline {
                return Err(ApiError::new(
                    ErrorCode::Timeout,
                    "the login was not completed in time",
                ));
            }
            tokio::time::sleep(interval).await;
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
        Ok(LoginResult { account })
    }

    /// `login.logout`: closes every room and forgets the account.
    pub(crate) async fn logout(&self) -> ApiResult<()> {
        self.stop_rooms();
        lock(&self.net.login).take();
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
