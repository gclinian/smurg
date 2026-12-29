//! The workers-rs parts (wasm32 only).

use crate::{CellEntry, CellOp, CellReply, SocketAttachment, internal, room_name};
use futures_util::future::{Either, join_all, select};
use smurg_proto::SigningKey;
use smurg_proto::ids::{UserId, WorkspaceId};
use smurg_proto::relay::{Bytes32, Jwk};
use smurg_relay_core::{
    Access, BillingConfig, BoxFuture, Clock, ConnId, ContactsConfig, Effect, Frame, GoogleConfig, JsonApi,
    OidcClient, OutboundRequest, OutboundResponse, PendingProof, PlanConfig, ProofOutcome, Random, Relay,
    RelayConfig, Request as CoreRequest, Response as CoreResponse, Room, SocketState, Stats, Storage,
    StorageError,
    billing::Billing,
    contacts, notices, plan,
    router::own_room_fits,
    stats::{Event as StatEvent, Kind as StatKind},
};
use std::time::Duration;
use worker::{
    AnalyticsEngineDataPointBuilder, AnalyticsEngineDataset, DurableObject, Env, Fetch, Headers, Method,
    ObjectNamespace, Request, RequestInit, Response, Result, ScheduleContext, ScheduledEvent, State,
    WebSocket, WebSocketIncomingMessage, WebSocketPair, durable_object, event, wasm_bindgen::JsValue,
};

const ROOMS: &str = "ROOMS";
const CELLS: &str = "CELLS";
const STATS: &str = "STATS";
const OIDC_TIMEOUT: Duration = Duration::from_secs(10);
/// The mailing service (docs/RELEASING.md, "Email"); `RESEND_API` names another origin (a local test).
const RESEND: &str = "https://api.resend.com";
/// The payment service (docs/RELEASING.md, "The plan"); `POLAR_API` names another origin (its sandbox).
const POLAR: &str = "https://api.polar.sh";
/// The version of Polar's API that `billing.rs` is written for. A request that names none gets Polar's current
/// one, which changes over time.
const POLAR_VERSION: &str = "2026-10";
/// Contacts per run of the cron trigger: each takes up to four requests, and a Worker on the Free plan
/// may make 50 per run.
const CONTACTS_PER_RUN: u64 = 10;
/// What one run may do about the plan: the requests to other services are part of the same 50.
const PLAN_PER_RUN: notices::Most = notices::Most {
    accounts: 150,
    mails: 5,
    questions: 4,
};

// -------------------------------------------------------------------------------------------------
// Platform pieces

struct JsClock;
impl Clock for JsClock {
    fn now_ms(&self) -> u64 {
        worker::Date::now().as_millis()
    }
}

struct JsRandom;
impl Random for JsRandom {
    fn fill(&self, buf: &mut [u8]) -> std::result::Result<(), String> {
        getrandom::fill(buf).map_err(|e| e.to_string())
    }
}

/// The core's storage over one [`KvCell`] Durable Object per key.
struct CellStorage {
    ns: ObjectNamespace,
}

impl CellStorage {
    async fn call(&self, key: &str, op: CellOp) -> std::result::Result<CellReply, StorageError> {
        let err = |e: worker::Error| StorageError(e.to_string());
        let stub = self.ns.get_by_name(key).map_err(err)?;
        let body = serde_json::to_string(&op).map_err(|e| StorageError(e.to_string()))?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_body(Some(JsValue::from_str(&body)));
        let req = Request::new_with_init("https://cell.internal/", &init).map_err(err)?;
        let mut res = stub.fetch_with_request(req).await.map_err(err)?;
        if res.status_code() != 200 {
            return Err(StorageError(format!("cell answered HTTP {}", res.status_code())));
        }
        res.json::<CellReply>().await.map_err(err)
    }
}

impl Storage for CellStorage {
    async fn get(&self, key: &str) -> std::result::Result<Option<String>, StorageError> {
        Ok(self.call(key, CellOp::Get).await?.value)
    }

    async fn put(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> std::result::Result<(), StorageError> {
        self.call(
            key,
            CellOp::Put {
                value,
                expires_at: expires_at_ms,
            },
        )
        .await?;
        Ok(())
    }

    async fn put_if_absent(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> std::result::Result<bool, StorageError> {
        Ok(self
            .call(
                key,
                CellOp::PutIfAbsent {
                    value,
                    expires_at: expires_at_ms,
                },
            )
            .await?
            .stored)
    }

    async fn delete(&self, key: &str) -> std::result::Result<(), StorageError> {
        self.call(key, CellOp::Delete).await?;
        Ok(())
    }

    async fn add(&self, key: &str, by: u64) -> std::result::Result<u64, StorageError> {
        self.call(key, CellOp::Add { by })
            .await?
            .value
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| StorageError("the cell answered no number".into()))
    }

    async fn swap(
        &self,
        key: &str,
        old: Option<String>,
        value: String,
    ) -> std::result::Result<bool, StorageError> {
        Ok(self.call(key, CellOp::Swap { old, value }).await?.stored)
    }
}

/// The core's events as data points of a Workers Analytics Engine dataset (the binding `STATS`;
/// docs/STATISTICS.md lists the columns). A relay without the binding counts nothing.
struct EngineStats(AnalyticsEngineDataset);

impl Stats for EngineStats {
    fn record(&self, e: &StatEvent) {
        let totals = e.totals.unwrap_or_default();
        let point = AnalyticsEngineDataPointBuilder::new()
            .indexes([e.account.as_str()])
            .add_blob(e.kind.name())
            .add_blob(e.detail)
            .add_blob(e.client)
            .add_blob(if e.first { "new" } else { "" })
            .add_blob(e.workspace.as_str())
            .add_blob(e.machine.as_str())
            .add_blob(e.version.as_str())
            // Whole numbers far below 2^53: exact as a double.
            .add_double(e.accounts.unwrap_or(0) as f64)
            .add_double(totals.0 as f64)
            .add_double(totals.1 as f64)
            .add_double(totals.2 as f64)
            .build();
        // Never a reason to fail the request.
        if let Err(err) = self.0.write_data_point(&point) {
            worker::console_error!("smurg relay: a count was not written: {err}");
        }
    }
}

/// Google's token endpoint through `worker::Fetch`, capped at 10 s.
struct FetchOidc;

impl OidcClient for FetchOidc {
    async fn post_form(&self, req: OutboundRequest) -> std::result::Result<OutboundResponse, String> {
        let headers = Headers::new();
        for (n, v) in &req.headers {
            headers.set(n, v).map_err(|e| e.to_string())?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&req.body)));
        let request = Request::new_with_init(&req.url, &init).map_err(|e| e.to_string())?;
        let fetch = Fetch::Request(request);
        let send = Box::pin(fetch.send());
        let delay = Box::pin(worker::Delay::from(OIDC_TIMEOUT));
        let mut res = match select(send, delay).await {
            Either::Left((r, _)) => r.map_err(|e| e.to_string())?,
            Either::Right(_) => return Err("timed out".to_string()),
        };
        let body = res.bytes().await.map_err(|e| e.to_string())?;
        Ok(OutboundResponse {
            status: res.status_code(),
            body,
        })
    }
}

/// The API of another service with the relay's key: Resend, Polar.
struct KeyedApi {
    origin: String,
    key: String,
    polar_version: Option<&'static str>,
}

impl KeyedApi {
    fn polar(env: &Env) -> Option<KeyedApi> {
        let api = KeyedApi::of(env, "POLAR_ACCESS_TOKEN", "POLAR_API", POLAR)?;
        Some(KeyedApi {
            polar_version: Some(POLAR_VERSION),
            ..api
        })
    }

    /// The service whose key is the secret `key`; `None` without one.
    fn of(env: &Env, key: &str, origin: &str, default: &str) -> Option<KeyedApi> {
        let key = env_text(env, key).map(|k| k.trim().to_string())?;
        (!key.is_empty()).then(|| KeyedApi {
            origin: env_text(env, origin)
                .filter(|o| !o.trim().is_empty())
                .unwrap_or_else(|| default.to_string()),
            key,
            polar_version: None,
        })
    }

    async fn send(
        &self,
        method: &'static str,
        path: String,
        body: Option<serde_json::Value>,
        once: Option<String>,
    ) -> std::result::Result<OutboundResponse, String> {
        let text = |e: worker::Error| e.to_string();
        let headers = Headers::new();
        headers
            .set("authorization", &format!("Bearer {}", self.key))
            .map_err(text)?;
        // Resend refuses requests that name no program.
        headers.set("user-agent", "smurg-relay").map_err(text)?;
        if let Some(v) = self.polar_version {
            headers.set("polar-version", v).map_err(text)?;
        }
        if let Some(once) = once {
            headers.set("idempotency-key", &once).map_err(text)?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::from(method.to_string()));
        if let Some(b) = body {
            headers.set("content-type", "application/json").map_err(text)?;
            init.with_body(Some(JsValue::from_str(&b.to_string())));
        }
        init.with_headers(headers);
        let request = Request::new_with_init(&format!("{}{path}", self.origin), &init).map_err(text)?;
        let fetch = Fetch::Request(request);
        let send = Box::pin(fetch.send());
        let delay = Box::pin(worker::Delay::from(OIDC_TIMEOUT));
        let mut res = match select(send, delay).await {
            Either::Left((r, _)) => r.map_err(text)?,
            Either::Right(_) => return Err("timed out".to_string()),
        };
        let body = res.bytes().await.map_err(text)?;
        Ok(OutboundResponse {
            status: res.status_code(),
            body,
        })
    }
}

impl JsonApi for KeyedApi {
    fn request(
        &self,
        method: &'static str,
        path: String,
        body: Option<serde_json::Value>,
        once: Option<String>,
    ) -> BoxFuture<'_, std::result::Result<OutboundResponse, String>> {
        Box::pin(self.send(method, path, body, once))
    }
}

fn env_text(env: &Env, name: &str) -> Option<String> {
    if let Ok(s) = env.secret(name) {
        return Some(s.to_string());
    }
    env.var(name).ok().map(|v| v.to_string())
}

/// The relay's configuration from the environment; `None` (the Worker answers 503) when a required
/// value is missing or malformed: fail closed.
fn config(env: &Env) -> Option<RelayConfig> {
    let issuer =
        env_text(env, "RELAY_ISSUER").filter(|s| s.starts_with("https://") || s.starts_with("http://"))?;
    let key_hex = env_text(env, "RELAY_SIGNING_KEY")?;
    let mut key = [0u8; 32];
    hex::decode_to_slice(key_hex.trim(), &mut key).ok()?;
    let mut c = RelayConfig::new(issuer, SigningKey::from_bytes(&key));
    let dev = env_text(env, "DEV_LOGIN").is_some_and(|v| v == "1");
    c.dev_login = dev;
    c.query_token = dev;
    c.web_origins = RelayConfig::parse_web_origins(&env_text(env, "WEB_ORIGINS").unwrap_or_default());
    if let Some(prev) = env_text(env, "RELAY_PREVIOUS_JWKS").filter(|s| !s.trim().is_empty()) {
        c.previous_keys = serde_json::from_str::<Vec<Jwk>>(&prev).ok()?;
    }
    if let (Some(id), Some(secret)) = (
        env_text(env, "GOOGLE_CLIENT_ID").filter(|s| !s.is_empty()),
        env_text(env, "GOOGLE_CLIENT_SECRET").filter(|s| !s.is_empty()),
    ) {
        c.google = Some(GoogleConfig::new(id, secret));
    }
    c.contacts = env_text(env, "CONTACTS_PRIVACY_URL")
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(|privacy_url| ContactsConfig {
            privacy_url,
            forget: env_text(env, "CONTACTS_FORGET")
                .unwrap_or_default()
                .split([',', ' ', '\n'])
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        });
    c.plan = plan_config(env);
    let text = |name: &str| {
        env_text(env, name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if let (Some(product), Some(webhook_secret)) = (text("POLAR_PRODUCT_ID"), text("POLAR_WEBHOOK_SECRET")) {
        c.billing = Some(BillingConfig {
            product,
            webhook_secret,
        });
    }
    Some(c)
}

/// The plan ([`smurg_relay_core::plan`]), when `PLAN_STARTS_AT` says when it starts (`2027-02-09T00:00:00Z`).
/// A date that cannot be read is no plan: nobody is shut out by a slip.
fn plan_config(env: &Env) -> Option<PlanConfig> {
    let text = env_text(env, "PLAN_STARTS_AT").filter(|s| !s.trim().is_empty())?;
    let at = worker::js_sys::Date::parse(text.trim());
    if !at.is_finite() || at <= 0.0 {
        worker::console_error!("smurg relay: PLAN_STARTS_AT is no date: there is no plan");
        return None;
    }
    // A whole number of milliseconds far below 2^53.
    let mut plan = PlanConfig::new(at as u64);
    plan.free = env_text(env, "PLAN_FREE_ACCOUNTS")
        .unwrap_or_default()
        .split([',', ' ', '\n'])
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    // The same list as the contacts': who is to be deleted.
    plan.forget = env_text(env, "CONTACTS_FORGET")
        .unwrap_or_default()
        .split([',', ' ', '\n'])
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let days = |name: &str| env_text(env, name).and_then(|v| v.trim().parse::<f64>().ok());
    let ms = |d: f64| (d.max(0.0) * 86_400_000.0) as u64;
    if let Some(d) = days("PLAN_TRIAL_DAYS") {
        plan.trial_ms = ms(d);
    }
    if let Some(d) = days("PLAN_GRACE_DAYS") {
        plan.grace_ms = ms(d);
    }
    Some(plan)
}

/// Asks the rooms of these workspaces to look again at what their sockets may do. A room that cannot be
/// asked looks by itself within a day.
async fn recheck_rooms(env: &Env, rooms: &[WorkspaceId]) {
    let ask = |ws: WorkspaceId| async move {
        let headers = Headers::new();
        headers.set(internal::WORKSPACE, &ws.to_string())?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post).with_headers(headers);
        let req = Request::new_with_init(&format!("https://room.internal{}", internal::RECHECK), &init)?;
        env.durable_object(ROOMS)?
            .get_by_name(&room_name(&ws, false))?
            .fetch_with_request(req)
            .await
    };
    let mut left = rooms.to_vec();
    for _ in 0..3 {
        let done = join_all(left.iter().copied().map(ask)).await;
        left = left
            .into_iter()
            .zip(done)
            .filter(|(_, r)| !r.as_ref().is_ok_and(|r| r.status_code() == 200))
            .map(|(ws, _)| ws)
            .collect();
        if left.is_empty() {
            return;
        }
    }
    worker::console_error!("smurg relay: {} rooms were not asked again", left.len());
}

async fn to_core(req: &mut Request) -> Result<CoreRequest> {
    let url = req.url()?;
    let mut headers = req
        .headers()
        .entries()
        .map(|(n, v)| (n.to_ascii_lowercase(), v))
        // Only Cloudflare says where a request comes from.
        .filter(|(n, _)| n != "cf-ipcountry")
        .collect::<Vec<_>>();
    if let Some(country) = req.cf().and_then(worker::Cf::country) {
        headers.push(("cf-ipcountry".into(), country));
    }
    let client_ip = req.headers().get("cf-connecting-ip")?;
    let body = match req.method() {
        Method::Get | Method::Head => Vec::new(),
        _ => req.bytes().await.unwrap_or_default(),
    };
    Ok(CoreRequest {
        method: req.method().to_string().to_ascii_uppercase(),
        path: url.path().to_string(),
        query: url.query().unwrap_or("").to_string(),
        headers,
        body,
        client_ip,
    })
}

fn to_worker(r: CoreResponse) -> Result<Response> {
    let headers = Headers::new();
    for (n, v) in &r.headers {
        headers.append(n, v)?;
    }
    Ok(Response::from_bytes(r.body)?
        .with_status(r.status)
        .with_headers(headers))
}

fn unavailable() -> Result<Response> {
    to_worker(CoreResponse::error(
        503,
        smurg_proto::ErrorCode::Unavailable,
        "the relay is not configured",
    ))
}

// -------------------------------------------------------------------------------------------------
// The fetch handler

#[event(fetch)]
async fn fetch(mut req: Request, env: Env, _ctx: worker::Context) -> Result<Response> {
    let Some(cfg) = config(&env) else {
        worker::console_error!("smurg relay: RELAY_ISSUER or RELAY_SIGNING_KEY missing or malformed");
        return unavailable();
    };
    let core_req = to_core(&mut req).await?;
    let relay = Relay::new(
        cfg,
        CellStorage {
            ns: env.durable_object(CELLS)?,
        },
        FetchOidc,
        Box::new(JsClock),
        Box::new(JsRandom),
    );
    let relay = match env.analytics_engine(STATS) {
        Ok(dataset) => relay.with_stats(Box::new(EngineStats(dataset))),
        Err(_) => relay,
    };
    let relay = match KeyedApi::polar(&env) {
        Some(polar) => relay.with_payments(Box::new(polar)),
        None => relay,
    };
    if !core_req.path.starts_with(smurg_proto::relay::paths::WS_PREFIX) {
        let r = relay.handle(&core_req).await;
        recheck_rooms(&env, &r.rooms).await;
        return to_worker(r);
    }
    // A request that does not upgrade gets the router's answer (the checks' error, or 426) and is not
    // counted as a connection.
    let is_upgrade = core_req
        .header_value("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if !is_upgrade {
        return to_worker(relay.handle(&core_req).await);
    }
    let admission = match relay.admit(&core_req).await {
        Ok(a) => a,
        Err(r) => return to_worker(r),
    };
    let headers = Headers::new();
    headers.set("upgrade", "websocket")?;
    headers.set(internal::USER, admission.account.user.as_str())?;
    headers.set(
        internal::MACHINE_KEY,
        &Bytes32(admission.machine_key).to_base64url(),
    )?;
    headers.set(internal::WORKSPACE, &admission.workspace.to_string())?;
    headers.set(internal::OWNER_USER, admission.owner_user.as_str())?;
    if admission.own {
        headers.set(internal::OWN, "1")?;
    }
    headers.set(internal::ACCESS, &serde_json::to_string(&admission.access)?)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let forward = Request::new_with_init("https://room.internal/connect", &init)?;
    let stub = env
        .durable_object(ROOMS)?
        .get_by_name(&room_name(&admission.workspace, admission.own))?;
    stub.fetch_with_request(forward).await
}

// -------------------------------------------------------------------------------------------------
// The cron trigger

/// Hands the contacts that changed to the mailing service ([`contacts`]), and looks after the plans
/// ([`notices`]): the mails that are due, and the payments whose news did not come. Does nothing on a
/// relay with neither. Logs counts and statuses only.
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let Some(cfg) = config(&env) else {
        return;
    };
    let ns = match env.durable_object(CELLS) {
        Ok(ns) => ns,
        Err(e) => {
            worker::console_error!("smurg relay: scheduled: {e}");
            return;
        }
    };
    let storage = CellStorage { ns };
    let mail = KeyedApi::of(&env, "RESEND_API_KEY", "RESEND_API", RESEND);
    if let Some(contacts) = &cfg.contacts {
        sync_contacts(&env, &storage, contacts, mail.as_ref()).await;
    }
    if cfg.plan.is_some() {
        look_after_plans(&env, &storage, &cfg, mail.as_ref()).await;
    }
}

/// Without `RESEND_API_KEY` the contacts wait in the relay's storage.
async fn sync_contacts(env: &Env, storage: &CellStorage, cfg: &ContactsConfig, mail: Option<&KeyedApi>) {
    let mail = mail.map(|m| m as &dyn JsonApi);
    let mut done = Vec::new();
    if !cfg.forget.is_empty() {
        done.push(contacts::forget(storage, mail, &cfg.forget).await);
    }
    if let Some(mail) = mail {
        let segment = env_text(env, "RESEND_NEWS_SEGMENT").filter(|s| !s.trim().is_empty());
        let segment = segment.as_deref().map(str::trim);
        done.push(contacts::sync(storage, mail, segment, JsClock.now_ms(), CONTACTS_PER_RUN).await);
    }
    for r in done {
        match r {
            Ok(contacts::Synced { problem: None, .. }) => {}
            Ok(r) => worker::console_error!("smurg relay: contacts: {r:?}"),
            Err(e) => worker::console_error!("smurg relay: contacts: {e}"),
        }
    }
}

/// Mails go out only with `MAIL_FROM`.
async fn look_after_plans(env: &Env, storage: &CellStorage, cfg: &RelayConfig, mail: Option<&KeyedApi>) {
    let Some(plan) = &cfg.plan else { return };
    let text = |name: &str| env_text(env, name).filter(|v| !v.trim().is_empty());
    let polar = KeyedApi::polar(env);
    let billing = polar.as_ref().zip(cfg.billing.as_ref()).map(|(api, c)| Billing {
        api,
        product: &c.product,
    });
    let mailer = mail.zip(text("MAIL_FROM")).map(|(api, from)| notices::Mailer {
        api,
        from,
        reply_to: text("MAIL_REPLY_TO"),
    });
    let page = cfg.web_origins.first().map_or("", String::as_str);
    let now = JsClock.now_ms();
    let done = notices::round(
        storage,
        plan,
        billing.as_ref(),
        mailer.as_ref(),
        page,
        now,
        PLAN_PER_RUN,
    )
    .await;
    let r = match done {
        Ok(r) => r,
        Err(e) => {
            worker::console_error!("smurg relay: plans: {e}");
            return;
        }
    };
    if let Some(p) = &r.problem {
        worker::console_error!("smurg relay: plans: {p}");
    }
    if let Ok(stats) = env.analytics_engine(STATS).map(EngineStats) {
        for e in &r.events {
            stats.record(e);
        }
        if let Some(t) = r.totals {
            let mut e = StatEvent::new(StatKind::PlanTotals, String::new());
            e.totals = Some((t.trial, t.paying, t.cents));
            stats.record(&e);
        }
    }
    recheck_rooms(env, &r.rooms).await;
}

// -------------------------------------------------------------------------------------------------
// WorkspaceRoom

/// One workspace's room (Durable Object, WebSocket Hibernation API).
#[durable_object]
pub struct WorkspaceRoom {
    state: State,
    env: Env,
    plan: Option<PlanConfig>,
}

fn attachment_of(ws: &WebSocket) -> Option<SocketAttachment> {
    ws.deserialize_attachment::<SocketAttachment>().ok().flatten()
}

/// Which room a socket is in, as its attachment says: the workspace's claimant (for an own room, the
/// account) and whether it is an own room.
#[derive(Clone)]
struct RoomOf {
    owner_user: UserId,
    own: bool,
    workspace: Option<WorkspaceId>,
}

impl RoomOf {
    fn of(att: &SocketAttachment) -> RoomOf {
        RoomOf {
            owner_user: att.owner_user.clone(),
            own: att.own,
            workspace: att.workspace,
        }
    }

    fn with(&self, state: SocketState) -> SocketAttachment {
        SocketAttachment {
            state,
            owner_user: self.owner_user.clone(),
            own: self.own,
            workspace: self.workspace,
        }
    }
}

/// Which sockets [`WorkspaceRoom::recheck`] asks about.
#[derive(Clone, Copy)]
enum Ask {
    /// All.
    All,
    /// Those whose time is over.
    Due,
    /// One.
    One(ConnId),
}

impl WorkspaceRoom {
    /// The room as the open sockets describe it, plus `extra` (a socket that just closed, which the
    /// runtime may no longer list). Returns the room, the socket of each connection, and the sockets
    /// to close because they duplicate a machine.
    fn rebuild(
        &self,
        room_of: &RoomOf,
        extra: Option<(&WebSocket, &smurg_relay_core::Attachment)>,
    ) -> (Room, Vec<(ConnId, WebSocket)>) {
        let mut sockets: Vec<(ConnId, WebSocket)> = Vec::new();
        let mut states = Vec::new();
        for ws in self.state.get_websockets() {
            // Pending (unproven) and gone sockets are not in the room and get nothing from it.
            if let Some(SocketState::Member(a)) = attachment_of(&ws).map(|s| s.state) {
                sockets.push((a.conn, ws));
                states.push(SocketState::Member(a));
            }
        }
        if let Some((ws, a)) = extra
            && !sockets.iter().any(|(c, _)| *c == a.conn)
        {
            states.push(SocketState::Member(a.clone()));
            sockets.push((a.conn, ws.clone()));
        }
        let (room, stale) = Room::from_sockets(room_of.owner_user.clone(), states);
        for c in stale {
            if let Some((_, ws)) = sockets.iter().find(|(x, _)| *x == c) {
                let _ = ws.serialize_attachment(room_of.with(SocketState::Gone));
                let _ = ws.close(Some(smurg_proto::relay::BYE_REPLACED), Some("replaced"));
            }
        }
        let room = room.asking_for_members(self.plan.is_some() && !room_of.own);
        (room, sockets)
    }

    /// Asks again what the sockets in the room of `ws` may do.
    async fn recheck(&self, ws: WorkspaceId, ask: Ask) -> Result<()> {
        let Some(room_of) = self
            .state
            .get_websockets()
            .iter()
            .filter_map(attachment_of)
            .find(|a| matches!(a.state, SocketState::Member(_)))
            .map(|a| RoomOf {
                workspace: Some(ws),
                ..RoomOf::of(&a)
            })
        else {
            return Ok(());
        };
        if room_of.own {
            return Ok(());
        }
        let now = JsClock.now_ms();
        let (room, _) = self.rebuild(&room_of, None);
        let asked: Vec<_> = match ask {
            Ask::Due => room.due(now),
            Ask::All => room.connections().cloned().collect(),
            Ask::One(conn) => room.attachment(conn).cloned().into_iter().collect(),
        };
        if !asked.is_empty() {
            let storage = CellStorage {
                ns: self.env.durable_object(CELLS)?,
            };
            let next = plan::recheck(&storage, self.plan.as_ref(), ws, &room_of.owner_user, &asked, now)
                .await
                .map_err(|e| worker::Error::RustError(e.to_string()))?;
            // Sockets may have come and gone meanwhile.
            let (mut room, sockets) = self.rebuild(&room_of, None);
            for (conn, access) in next {
                let effects = room.set_access(conn, access);
                self.execute(&room_of, effects, &sockets);
            }
        }
        let (room, _) = self.rebuild(&room_of, None);
        if let Some(at) = room.next_due() {
            self.arm(at).await?;
        }
        Ok(())
    }

    fn execute(&self, room_of: &RoomOf, effects: Vec<Effect>, sockets: &[(ConnId, WebSocket)]) {
        for e in effects {
            match e {
                Effect::Send { conn, frame } => {
                    if let Some((_, ws)) = sockets.iter().find(|(c, _)| *c == conn) {
                        let _ = match frame {
                            Frame::Text(t) => ws.send_with_str(t),
                            Frame::Binary(b) => ws.send_with_bytes(b),
                        };
                    }
                }
                Effect::Store(a) => {
                    if let Some((_, ws)) = sockets.iter().find(|(c, _)| *c == a.conn) {
                        let _ = ws.serialize_attachment(room_of.with(SocketState::Member(a)));
                    }
                }
                Effect::Close { conn, code, reason } => {
                    if let Some((_, ws)) = sockets.iter().find(|(c, _)| *c == conn) {
                        // The room no longer counts it, even while the runtime still lists it.
                        let _ = ws.serialize_attachment(room_of.with(SocketState::Gone));
                        let _ = ws.close(Some(code), Some(reason));
                    }
                }
            }
        }
    }

    /// A frame from a socket in the room.
    fn on_member_frame(
        &self,
        ws: &WebSocket,
        room_of: &RoomOf,
        me: &smurg_relay_core::Attachment,
        f: impl FnOnce(&mut Room, ConnId) -> Vec<Effect>,
    ) {
        let (mut room, sockets) = self.rebuild(room_of, Some((ws, me)));
        let effects = f(&mut room, me.conn);
        self.execute(room_of, effects, &sockets);
    }

    /// A text frame from a socket that has not proven its key: only a correct `prove` lets it into
    /// the room; a wrong one closes it and counts against the account.
    async fn on_pending_text(&self, ws: &WebSocket, room_of: &RoomOf, p: &PendingProof, text: &str) {
        match p.on_text(text, JsClock.now_ms()) {
            ProofOutcome::Ignored => {}
            ProofOutcome::Refused(effects) => self.refuse_pending(ws, room_of, p, effects).await,
            ProofOutcome::Proven { user, machine } => {
                // Only the account of an own room enters it, and never a socket of another kind of
                // room. The Worker's routing gives both; checked again here so that a change of the
                // routing cannot mix rooms.
                let mine = room_of.with(SocketState::Gone);
                let fits = own_room_fits(room_of.own, &user, &room_of.owner_user, &p.workspace)
                    && self
                        .state
                        .get_websockets()
                        .iter()
                        .filter_map(attachment_of)
                        .filter(|a| matches!(a.state, SocketState::Member(_)))
                        .all(|a| a.same_room(&mine));
                if !fits {
                    let _ = ws.serialize_attachment(mine);
                    let bye = smurg_proto::relay::RelayMsg::Bye {
                        code: smurg_proto::relay::BYE_UNAUTHORIZED,
                        reason: "not this account's room".into(),
                    };
                    let _ = ws.send_with_str(bye.to_json().unwrap_or_default());
                    let _ = ws.close(
                        Some(smurg_proto::relay::BYE_UNAUTHORIZED),
                        Some("not this account's room"),
                    );
                    return;
                }
                let (mut room, mut sockets) = self.rebuild(room_of, None);
                let ask = self.plan.is_some() && !room_of.own && user != room_of.owner_user;
                let connected = room.connect_as(p.conn, user, machine, p.access.clone());
                let ask = ask && connected.accepted.is_some();
                let until = connected.accepted.as_ref().and_then(|a| a.access.until());
                let state = match &connected.accepted {
                    Some(a) => SocketState::Member(a.clone()),
                    None => SocketState::Gone,
                };
                let _ = ws.serialize_attachment(room_of.with(state));
                sockets.push((p.conn, ws.clone()));
                self.execute(room_of, connected.effects, &sockets);
                if let Some(at) = until
                    && let Err(e) = self.arm(at).await
                {
                    worker::console_error!("smurg relay: a room cannot set its alarm: {e}");
                }
                // What it may do was asked before it proved its key; it may be different by now, and
                // whoever changed it did not see this socket in the room.
                if ask && let Err(e) = self.recheck(p.workspace, Ask::One(p.conn)).await {
                    worker::console_error!("smurg relay: a new socket was not asked about again: {e}");
                }
            }
        }
    }

    async fn refuse_pending(&self, ws: &WebSocket, room_of: &RoomOf, p: &PendingProof, effects: Vec<Effect>) {
        let _ = ws.serialize_attachment(room_of.with(SocketState::Gone));
        self.execute(room_of, effects, &[(p.conn, ws.clone())]);
        // A storage error only loses one count of the limit; the socket is refused either way.
        if let Ok(ns) = self.env.durable_object(CELLS) {
            let storage = CellStorage { ns };
            let _ = smurg_relay_core::router::note_failed_proof(
                &storage,
                JsClock.now_ms(),
                &p.user,
                &p.workspace,
            )
            .await;
        }
    }

    /// Makes sure the alarm fires no later than `deadline_ms`.
    async fn arm(&self, deadline_ms: u64) -> Result<()> {
        let storage = self.state.storage();
        let current = storage.get_alarm().await?;
        let later = current.is_none_or(|at| at < 0 || at as u64 > deadline_ms);
        if later {
            let now = JsClock.now_ms();
            storage
                .set_alarm(Duration::from_millis(deadline_ms.saturating_sub(now).max(1)))
                .await?;
        }
        Ok(())
    }

    fn on_gone(&self, ws: &WebSocket) {
        let Some(att) = attachment_of(ws) else {
            return;
        };
        let room_of = RoomOf::of(&att);
        let me = match att.state {
            SocketState::Member(me) => me,
            SocketState::Pending(_) => {
                let _ = ws.serialize_attachment(room_of.with(SocketState::Gone));
                return;
            }
            SocketState::Gone => return,
        };
        let (mut room, sockets) = self.rebuild(&room_of, Some((ws, &me)));
        let _ = ws.serialize_attachment(room_of.with(SocketState::Gone));
        let effects = room.disconnect(me.conn);
        self.execute(&room_of, effects, &sockets);
    }
}

impl DurableObject for WorkspaceRoom {
    fn new(state: State, env: Env) -> Self {
        // Pings are answered by the runtime without waking the object.
        if let Ok(pair) =
            worker::worker_sys::WebSocketRequestResponsePair::new(r#"{"t":"ping"}"#, r#"{"t":"pong"}"#)
        {
            state.set_websocket_auto_response(&pair);
        }
        let plan = plan_config(&env);
        WorkspaceRoom { state, env, plan }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let h = req.headers();
        if req.path() == internal::RECHECK {
            if let Some(ws) = h
                .get(internal::WORKSPACE)?
                .and_then(|w| w.parse::<WorkspaceId>().ok())
            {
                self.recheck(ws, Ask::All).await?;
            }
            return Response::ok("");
        }
        let access: Access = match h.get(internal::ACCESS)? {
            Some(a) => serde_json::from_str(&a)?,
            None => Access::default(),
        };
        let user = h.get(internal::USER)?.and_then(|u| u.parse::<UserId>().ok());
        let machine_key = h
            .get(internal::MACHINE_KEY)?
            .and_then(|k| Bytes32::from_base64url(&k).ok());
        let workspace = h
            .get(internal::WORKSPACE)?
            .and_then(|w| w.parse::<WorkspaceId>().ok());
        let owner_user = h
            .get(internal::OWNER_USER)?
            .and_then(|u| u.parse::<UserId>().ok());
        let own = h.get(internal::OWN)?.is_some_and(|v| v == "1");
        let (Some(user), Some(machine_key), Some(workspace), Some(owner_user)) =
            (user, machine_key, workspace, owner_user)
        else {
            return Response::error("bad internal request", 400);
        };
        if !own_room_fits(own, &user, &owner_user, &workspace) {
            return Response::error("not this account's room", 403);
        }
        let room_of = RoomOf {
            owner_user,
            own,
            workspace: Some(workspace),
        };
        let pair = WebSocketPair::new()?;
        let server = pair.server;
        self.state.accept_web_socket(&server);
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| worker::Error::RustError(e.to_string()))?;
        // Attachments go through serde-wasm-bindgen, where a number above 2^53 cannot be represented:
        // keep the handle to 53 random bits.
        let conn = u64::from_le_bytes(id) & ((1u64 << 53) - 1);
        // Not in the room until it proves its key: it waits with the challenge's state as its
        // attachment, so a hibernation before the answer loses nothing.
        let (pending, challenge) = PendingProof::start(
            conn,
            workspace,
            user,
            machine_key.0,
            access,
            &JsRandom,
            JsClock.now_ms(),
        )
        .map_err(worker::Error::RustError)?;
        let deadline = pending.deadline_ms;
        server.serialize_attachment(room_of.with(SocketState::Pending(pending)))?;
        self.execute(&room_of, vec![challenge], &[(conn, server)]);
        self.arm(deadline).await?;
        Response::from_websocket(pair.client)
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        let Some(att) = attachment_of(&ws) else {
            let _ = ws.close(Some(smurg_proto::relay::BYE_UNAUTHORIZED), Some("unknown socket"));
            return Ok(());
        };
        let room_of = RoomOf::of(&att);
        match (att.state, message) {
            (SocketState::Member(me), WebSocketIncomingMessage::Binary(b)) => {
                self.on_member_frame(&ws, &room_of, &me, |room, conn| room.binary(conn, b))
            }
            (SocketState::Member(me), WebSocketIncomingMessage::String(s)) => {
                self.on_member_frame(&ws, &room_of, &me, |room, conn| room.text(conn, &s))
            }
            (SocketState::Pending(p), WebSocketIncomingMessage::String(s)) => {
                self.on_pending_text(&ws, &room_of, &p, &s).await
            }
            // Binary frames before the proof, and anything from a socket the room dropped.
            (SocketState::Pending(_), WebSocketIncomingMessage::Binary(_)) | (SocketState::Gone, _) => {}
        }
        Ok(())
    }

    /// Closes the sockets whose proof did not arrive in time, asks again what the sockets whose time is
    /// over may do, and sets the alarm for the next one.
    async fn alarm(&self) -> Result<Response> {
        let now = JsClock.now_ms();
        let mut next: Option<u64> = None;
        let mut room: Option<WorkspaceId> = None;
        for ws in self.state.get_websockets() {
            let Some(att) = attachment_of(&ws) else {
                continue;
            };
            let room_of = RoomOf::of(&att);
            if let SocketState::Member(a) = &att.state
                && a.access.until().is_some()
            {
                room = room.or(att.workspace);
            }
            if let SocketState::Pending(p) = att.state {
                if p.expired(now) {
                    self.refuse_pending(&ws, &room_of, &p, p.timed_out()).await;
                } else {
                    next = Some(next.map_or(p.deadline_ms, |n| n.min(p.deadline_ms)));
                }
            }
        }
        if let Some(at) = next {
            self.state
                .storage()
                .set_alarm(Duration::from_millis(at.saturating_sub(now).max(1)))
                .await?;
        }
        if let Some(ws) = room
            && let Err(e) = self.recheck(ws, Ask::Due).await
        {
            // Nobody is thrown out because the storage had a bad moment: again in a minute.
            worker::console_error!("smurg relay: a room could not ask again: {e}");
            self.arm(now + 60_000).await?;
        }
        Response::ok("")
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _was_clean: bool,
    ) -> Result<()> {
        self.on_gone(&ws);
        Ok(())
    }

    async fn websocket_error(&self, ws: WebSocket, _error: worker::Error) -> Result<()> {
        self.on_gone(&ws);
        Ok(())
    }
}

// -------------------------------------------------------------------------------------------------
// KvCell

/// One storage key (Durable Object named by the key).
#[durable_object]
pub struct KvCell {
    state: State,
}

const ENTRY: &str = "e";

impl KvCell {
    async fn live(&self, now: u64) -> Result<Option<CellEntry>> {
        let e: Option<CellEntry> = self.state.storage().get(ENTRY).await?;
        match e {
            Some(e) if e.live(now) => Ok(Some(e)),
            Some(_) => {
                self.clear().await?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    async fn store(&self, entry: CellEntry) -> Result<()> {
        let s = self.state.storage();
        let exp = entry.expires_at;
        s.put(ENTRY, entry).await?;
        match exp {
            Some(at) => {
                s.set_alarm(Duration::from_millis(
                    at.saturating_sub(worker::Date::now().as_millis()).max(1),
                ))
                .await
            }
            None => s.delete_alarm().await,
        }
    }

    async fn clear(&self) -> Result<()> {
        let s = self.state.storage();
        s.delete_alarm().await?;
        s.delete_all().await
    }
}

impl DurableObject for KvCell {
    fn new(state: State, _env: Env) -> Self {
        KvCell { state }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let op: CellOp = match req.json().await {
            Ok(op) => op,
            Err(_) => return Response::error("bad cell op", 400),
        };
        let now = worker::Date::now().as_millis();
        let reply = match op {
            CellOp::Get => CellReply {
                value: self.live(now).await?.map(|e| e.value),
                stored: false,
            },
            CellOp::Put { value, expires_at } => {
                self.store(CellEntry { value, expires_at }).await?;
                CellReply {
                    value: None,
                    stored: true,
                }
            }
            CellOp::PutIfAbsent { value, expires_at } => {
                if self.live(now).await?.is_some() {
                    CellReply::default()
                } else {
                    self.store(CellEntry { value, expires_at }).await?;
                    CellReply {
                        value: None,
                        stored: true,
                    }
                }
            }
            // One step, like `Add` below.
            CellOp::Swap { old, value } => {
                let same = self.live(now).await?.map(|e| e.value) == old;
                if same {
                    self.store(CellEntry {
                        value,
                        expires_at: None,
                    })
                    .await?;
                }
                CellReply {
                    value: None,
                    stored: same,
                }
            }
            CellOp::Delete => {
                self.clear().await?;
                CellReply::default()
            }
            // One object handles one request at a time up to its next wait on something outside
            // its storage, so the read and the write below are one step.
            CellOp::Add { by } => {
                let n = self
                    .live(now)
                    .await?
                    .and_then(|e| e.value.parse::<u64>().ok())
                    .unwrap_or(0)
                    .saturating_add(by);
                self.store(CellEntry {
                    value: n.to_string(),
                    expires_at: None,
                })
                .await?;
                CellReply {
                    value: Some(n.to_string()),
                    stored: true,
                }
            }
        };
        Response::from_json(&reply)
    }

    async fn alarm(&self) -> Result<Response> {
        let now = worker::Date::now().as_millis();
        let e: Option<CellEntry> = self.state.storage().get(ENTRY).await?;
        match e {
            Some(e) if e.live(now) => {
                if let Some(at) = e.expires_at {
                    self.state
                        .storage()
                        .set_alarm(Duration::from_millis(at.saturating_sub(now).max(1)))
                        .await?;
                }
            }
            _ => self.clear().await?,
        }
        Response::ok("")
    }
}
