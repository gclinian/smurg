//! The workers-rs parts (wasm32 only).

use crate::{CellEntry, CellOp, CellReply, SocketAttachment, internal};
use futures_util::future::{Either, select};
use smurg_proto::SigningKey;
use smurg_proto::ids::{MachineId, UserId};
use smurg_proto::relay::Jwk;
use smurg_relay_core::{
    Clock, ConnId, Effect, Frame, GoogleConfig, OidcClient, OutboundRequest, OutboundResponse, Random, Relay,
    RelayConfig, Request as CoreRequest, Response as CoreResponse, Room, Storage, StorageError,
};
use std::time::Duration;
use worker::{
    DurableObject, Env, Fetch, Headers, Method, ObjectNamespace, Request, RequestInit, Response, Result,
    State, WebSocket, WebSocketIncomingMessage, WebSocketPair, durable_object, event, wasm_bindgen::JsValue,
};

const ROOMS: &str = "ROOMS";
const CELLS: &str = "CELLS";
const OIDC_TIMEOUT: Duration = Duration::from_secs(10);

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
    if let Some(prev) = env_text(env, "RELAY_PREVIOUS_JWKS").filter(|s| !s.trim().is_empty()) {
        c.previous_keys = serde_json::from_str::<Vec<Jwk>>(&prev).ok()?;
    }
    if let (Some(id), Some(secret)) = (
        env_text(env, "GOOGLE_CLIENT_ID").filter(|s| !s.is_empty()),
        env_text(env, "GOOGLE_CLIENT_SECRET").filter(|s| !s.is_empty()),
    ) {
        c.google = Some(GoogleConfig::new(id, secret));
    }
    Some(c)
}

async fn to_core(req: &mut Request) -> Result<CoreRequest> {
    let url = req.url()?;
    let headers = req
        .headers()
        .entries()
        .map(|(n, v)| (n.to_ascii_lowercase(), v))
        .collect::<Vec<_>>();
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
    if !core_req.path.starts_with(smurg_proto::relay::paths::WS_PREFIX) {
        return to_worker(relay.handle(&core_req).await);
    }
    let admission = match relay.admit(&core_req).await {
        Ok(a) => a,
        Err(r) => return to_worker(r),
    };
    let is_upgrade = core_req
        .header_value("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if !is_upgrade {
        return to_worker(relay.handle(&core_req).await);
    }
    let headers = Headers::new();
    headers.set("upgrade", "websocket")?;
    headers.set(internal::USER, admission.account.user.as_str())?;
    headers.set(internal::MACHINE, &admission.machine.to_string())?;
    headers.set(internal::OWNER_USER, admission.owner_user.as_str())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let forward = Request::new_with_init("https://room.internal/connect", &init)?;
    let stub = env
        .durable_object(ROOMS)?
        .get_by_name(&admission.workspace.to_string())?;
    stub.fetch_with_request(forward).await
}

// -------------------------------------------------------------------------------------------------
// WorkspaceRoom

/// One workspace's room (Durable Object, WebSocket Hibernation API).
#[durable_object]
pub struct WorkspaceRoom {
    state: State,
}

fn attachment_of(ws: &WebSocket) -> Option<SocketAttachment> {
    ws.deserialize_attachment::<SocketAttachment>().ok().flatten()
}

impl WorkspaceRoom {
    /// The room as the open sockets describe it, plus `extra` (a socket that just closed, which the
    /// runtime may no longer list). Returns the room, the socket of each connection, and the sockets
    /// to close because they duplicate a machine.
    fn rebuild(
        &self,
        owner_user: UserId,
        extra: Option<(&WebSocket, &smurg_relay_core::Attachment)>,
    ) -> (Room, Vec<(ConnId, WebSocket)>) {
        let mut sockets: Vec<(ConnId, WebSocket)> = Vec::new();
        let mut atts = Vec::new();
        for ws in self.state.get_websockets() {
            if let Some(a) = attachment_of(&ws).and_then(|s| s.room) {
                atts.push(a.clone());
                sockets.push((a.conn, ws));
            }
        }
        if let Some((ws, a)) = extra
            && !sockets.iter().any(|(c, _)| *c == a.conn)
        {
            atts.push(a.clone());
            sockets.push((a.conn, ws.clone()));
        }
        let (room, stale) = Room::from_connections(owner_user.clone(), atts);
        for c in stale {
            if let Some((_, ws)) = sockets.iter().find(|(x, _)| *x == c) {
                let _ = ws.serialize_attachment(SocketAttachment {
                    room: None,
                    owner_user: owner_user.clone(),
                });
                let _ = ws.close(Some(smurg_proto::relay::BYE_REPLACED), Some("replaced"));
            }
        }
        (room, sockets)
    }

    fn execute(&self, owner_user: &UserId, effects: Vec<Effect>, sockets: &[(ConnId, WebSocket)]) {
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
                Effect::Close { conn, code, reason } => {
                    if let Some((_, ws)) = sockets.iter().find(|(c, _)| *c == conn) {
                        // The room no longer counts it, even while the runtime still lists it.
                        let _ = ws.serialize_attachment(SocketAttachment {
                            room: None,
                            owner_user: owner_user.clone(),
                        });
                        let _ = ws.close(Some(code), Some(reason));
                    }
                }
            }
        }
    }

    fn on_frame(&self, ws: &WebSocket, f: impl FnOnce(&mut Room, ConnId) -> Vec<Effect>) {
        let Some(att) = attachment_of(ws) else {
            let _ = ws.close(Some(smurg_proto::relay::BYE_UNAUTHORIZED), Some("unknown socket"));
            return;
        };
        let Some(me) = att.room else {
            return;
        };
        let (mut room, sockets) = self.rebuild(att.owner_user.clone(), Some((ws, &me)));
        let effects = f(&mut room, me.conn);
        self.execute(&att.owner_user, effects, &sockets);
    }

    fn on_gone(&self, ws: &WebSocket) {
        let Some(att) = attachment_of(ws) else {
            return;
        };
        let Some(me) = att.room else {
            return;
        };
        let (mut room, sockets) = self.rebuild(att.owner_user.clone(), Some((ws, &me)));
        let _ = ws.serialize_attachment(SocketAttachment {
            room: None,
            owner_user: att.owner_user.clone(),
        });
        let effects = room.disconnect(me.conn);
        self.execute(&att.owner_user, effects, &sockets);
    }
}

impl DurableObject for WorkspaceRoom {
    fn new(state: State, _env: Env) -> Self {
        // Pings are answered by the runtime without waking the object.
        if let Ok(pair) =
            worker::worker_sys::WebSocketRequestResponsePair::new(r#"{"t":"ping"}"#, r#"{"t":"pong"}"#)
        {
            state.set_websocket_auto_response(&pair);
        }
        WorkspaceRoom { state }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let h = req.headers();
        let user = h.get(internal::USER)?.and_then(|u| u.parse::<UserId>().ok());
        let machine = h
            .get(internal::MACHINE)?
            .and_then(|m| m.parse::<MachineId>().ok());
        let owner_user = h
            .get(internal::OWNER_USER)?
            .and_then(|u| u.parse::<UserId>().ok());
        let (Some(user), Some(machine), Some(owner_user)) = (user, machine, owner_user) else {
            return Response::error("bad internal request", 400);
        };
        let pair = WebSocketPair::new()?;
        let server = pair.server;
        self.state.accept_web_socket(&server);
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| worker::Error::RustError(e.to_string()))?;
        // Attachments go through serde-wasm-bindgen, where a number above 2^53 cannot be represented:
        // keep the handle to 53 random bits.
        let conn = u64::from_le_bytes(id) & ((1u64 << 53) - 1);
        // Not counted until the room accepts it.
        server.serialize_attachment(SocketAttachment {
            room: None,
            owner_user: owner_user.clone(),
        })?;
        let (mut room, mut sockets) = self.rebuild(owner_user.clone(), None);
        let connected = room.connect(conn, user, machine);
        if let Some(a) = &connected.accepted {
            server.serialize_attachment(SocketAttachment {
                room: Some(a.clone()),
                owner_user: owner_user.clone(),
            })?;
        }
        sockets.push((conn, server));
        self.execute(&owner_user, connected.effects, &sockets);
        Response::from_websocket(pair.client)
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        match message {
            WebSocketIncomingMessage::Binary(b) => self.on_frame(&ws, |room, conn| room.binary(conn, b)),
            WebSocketIncomingMessage::String(s) => self.on_frame(&ws, |room, conn| room.text(conn, &s)),
        }
        Ok(())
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
            CellOp::Delete => {
                self.clear().await?;
                CellReply::default()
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
