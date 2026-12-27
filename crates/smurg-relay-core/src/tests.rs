//! Route tests with a fake clock, a counting random source, a fake OIDC client and the in-memory store.

use crate::auth::{GoogleConfig, RelayConfig};
use crate::http::{Request, Response, parse_urlencoded};
use crate::memory::MemoryStorage;
use crate::platform::{Clock, MaybeSend, OidcClient, OutboundRequest, OutboundResponse, Random};
use crate::router::Relay;
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use smurg_proto::SigningKey;
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::relay::{
    IdentityClaims, Jwks, identity_audience, jwt_verify_jwks, own_audience, x25519_public_key,
};
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

const ISSUER: &str = "http://relay.test";
const T0: u64 = 1_800_000_000_000;

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[derive(Clone)]
struct FakeClock(Arc<AtomicU64>);
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Counter(AtomicU64);
impl Random for Counter {
    fn fill(&self, buf: &mut [u8]) -> Result<(), String> {
        for b in buf.iter_mut() {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            // a simple mix so codes differ between draws
            *b = (n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct FakeOidc {
    answer: Arc<Mutex<Option<OutboundResponse>>>,
    seen: Arc<Mutex<Vec<OutboundRequest>>>,
}
impl OidcClient for FakeOidc {
    fn post_form(
        &self,
        req: OutboundRequest,
    ) -> impl Future<Output = Result<OutboundResponse, String>> + MaybeSend {
        self.seen.lock().unwrap().push(req);
        let a = self.answer.lock().unwrap().clone();
        async move { a.ok_or_else(|| "offline".to_string()) }
    }
}

struct T {
    relay: Relay<MemoryStorage, FakeOidc>,
    clock: Arc<AtomicU64>,
    oidc: FakeOidc,
}

impl T {
    fn new(dev: bool, google: bool) -> T {
        let clock = Arc::new(AtomicU64::new(T0));
        let mut config = RelayConfig::new(ISSUER, SigningKey::from_bytes(&[7; 32]));
        config.dev_login = dev;
        if google {
            config.google = Some(GoogleConfig::new("cid", "csecret"));
        }
        let c2 = clock.clone();
        let storage = MemoryStorage::new(move || c2.load(Ordering::SeqCst));
        let oidc = FakeOidc::default();
        let relay = Relay::new(
            config,
            storage,
            oidc.clone(),
            Box::new(FakeClock(clock.clone())),
            Box::new(Counter(AtomicU64::new(1))),
        );
        T { relay, clock, oidc }
    }
    fn send(&self, req: Request) -> Response {
        block_on(self.relay.handle(&req))
    }
    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
    fn json(r: &Response) -> Value {
        serde_json::from_slice(&r.body).unwrap_or(Value::Null)
    }
    fn dev_token(&self, email: &str) -> String {
        let r = self.send(Request::new("POST", "/api/dev/login").json(&json!({"name": "N", "email": email})));
        assert_eq!(r.status, 200, "{}", r.text());
        T::json(&r)["session_token"].as_str().unwrap().to_string()
    }
}

fn ws() -> WorkspaceId {
    WorkspaceId::from_random_bytes([3; 16])
}

fn bearer(req: Request, token: &str) -> Request {
    req.header("authorization", &format!("Bearer {token}"))
}

fn form(req: Request, pairs: &[(&str, &str)]) -> Request {
    req.header("content-type", "application/x-www-form-urlencoded")
        .body(crate::http::encode_urlencoded(pairs))
}

fn cookie(token: &str) -> String {
    format!("smurg_session={token}")
}

#[test]
fn dev_login_claim_identity_jwks() {
    let t = T::new(true, false);
    let alice = t.dev_token("alice@example.com");
    let bob = t.dev_token("bob@example.com");
    let claim = json!({"workspace_id": ws()});
    // identity before the claim: 404
    let idreq = json!({"workspace_id": ws(), "machine_id": MachineId::from_bytes([9; 16])});
    let r = t.send(bearer(Request::new("POST", "/api/identity").json(&idreq), &alice));
    assert_eq!(r.status, 404);
    let r = t.send(bearer(
        Request::new("POST", "/api/workspaces").json(&claim),
        &alice,
    ));
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(T::json(&r)["owner_user"], "dev:alice@example.com");
    // again by the same account: 200; by another: 409
    assert_eq!(
        t.send(bearer(
            Request::new("POST", "/api/workspaces").json(&claim),
            &alice
        ))
        .status,
        200
    );
    let r = t.send(bearer(Request::new("POST", "/api/workspaces").json(&claim), &bob));
    assert_eq!(r.status, 409);
    assert_eq!(T::json(&r)["error"], "conflict");
    // no bearer: 401; bad body: 400
    assert_eq!(
        t.send(Request::new("POST", "/api/workspaces").json(&claim))
            .status,
        401
    );
    assert_eq!(
        t.send(bearer(Request::new("POST", "/api/workspaces").body("{"), &alice))
            .status,
        400
    );
    assert_eq!(
        t.send(bearer(Request::new("POST", "/api/workspaces"), "garbage"))
            .status,
        401
    );
    // identity token, verified against the JWKS route
    let r = t.send(bearer(Request::new("POST", "/api/identity").json(&idreq), &bob));
    assert_eq!(r.status, 200);
    let tok = T::json(&r)["identity_token"].as_str().unwrap().to_string();
    let jwks: Jwks =
        serde_json::from_slice(&t.send(Request::new("GET", "/.well-known/jwks.json")).body).unwrap();
    let c: IdentityClaims = jwt_verify_jwks(&tok, &jwks, &identity_audience(&ws()), T0 / 1000).unwrap();
    assert_eq!(c.sub.as_str(), "dev:bob@example.com");
    assert_eq!(c.mk, MachineId::from_bytes([9; 16]));
    assert_eq!(c.iss, ISSUER);
    // a session expires
    t.advance((30 * 24 * 3600 + 60) * 1000);
    let r = t.send(bearer(Request::new("POST", "/api/identity").json(&idreq), &bob));
    assert_eq!(
        (r.status, T::json(&r)["error"].clone()),
        (401, json!("token_expired"))
    );
}

#[test]
fn dev_login_off() {
    let on = T::new(true, false);
    let tok = on.dev_token("a@b.c");
    let off = T::new(false, false);
    assert_eq!(
        off.send(Request::new("POST", "/api/dev/login").json(&json!({"name":"a","email":"a@b.c"})))
            .status,
        404
    );
    assert_eq!(off.send(Request::new("POST", "/auth/dev")).status, 404);
    // the same key, but dev tokens are refused while dev login is off
    let r = off.send(bearer(
        Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": ws()})),
        &tok,
    ));
    assert_eq!(r.status, 401);
    assert_eq!(
        on.send(Request::new("POST", "/api/dev/login").json(&json!({"name":"a","email":"nope"})))
            .status,
        400
    );
    assert_eq!(on.send(Request::new("GET", "/api/dev/login")).status, 405);
}

fn start(t: &T, ip: &str) -> Response {
    let mut req = Request::new("POST", "/api/device/start");
    req.client_ip = Some(ip.into());
    t.send(req)
}

fn poll(t: &T, device_code: &str) -> Response {
    t.send(Request::new("POST", "/api/device/poll").json(&json!({"device_code": device_code})))
}

fn approve(t: &T, token: &str, code: &str, decision: &str, account: &str) -> Response {
    t.send(form(
        Request::new("POST", "/device")
            .header("origin", ISSUER)
            .header("cookie", &cookie(token)),
        &[("code", code), ("account", account), ("decision", decision)],
    ))
}

#[test]
fn device_flow_allow() {
    let t = T::new(true, false);
    let r = start(&t, "10.0.0.1");
    assert_eq!(r.status, 200);
    let s = T::json(&r);
    let dc = s["device_code"].as_str().unwrap().to_string();
    let uc = s["user_code"].as_str().unwrap().to_string();
    assert_eq!(uc.len(), 9);
    assert_eq!(s["verification_uri"], format!("{ISSUER}/device?code={uc}"));
    assert_eq!(s["interval"], 5);
    // pending, then too fast, then on time again
    assert_eq!(T::json(&poll(&t, &dc)), json!({"pending": true}));
    let r = poll(&t, &dc);
    assert_eq!(r.status, 429);
    assert!(r.text().contains("slow_down"));
    t.advance(10_000);
    assert_eq!(poll(&t, &dc).status, 200);
    // a wrong secret is unknown
    let wrong = format!("{}.{}", &dc[..8], "x".repeat(43));
    assert_eq!(poll(&t, &wrong).status, 400);
    // the browser: login page first
    let r = t.send(Request::new("GET", &format!("/device?code={uc}")));
    assert_eq!(r.status, 200);
    assert!(r.text().contains("Dev login"));
    assert!(r.header_value("content-security-policy").is_some());
    // logged in: the confirmation screen
    let tok = t.dev_token("ann@example.com");
    let r = t.send(Request::new("GET", &format!("/device?code={uc}")).header("cookie", &cookie(&tok)));
    assert_eq!(r.status, 200);
    assert!(
        r.text().contains(&uc) && r.text().contains("10.0.0.1"),
        "{}",
        r.text()
    );
    // without the Origin: refused; another site: refused
    let r = t.send(form(
        Request::new("POST", "/device").header("cookie", &cookie(&tok)),
        &[("code", &uc)],
    ));
    assert_eq!(r.status, 403);
    let r = t.send(form(
        Request::new("POST", "/device")
            .header("origin", ISSUER)
            .header("sec-fetch-site", "cross-site")
            .header("cookie", &cookie(&tok)),
        &[("code", &uc)],
    ));
    assert_eq!(r.status, 403);
    // another account named on the form: 409
    assert_eq!(approve(&t, &tok, &uc, "allow", "dev:someone@else").status, 409);
    assert_eq!(approve(&t, &tok, &uc, "maybe", "dev:ann@example.com").status, 400);
    assert_eq!(approve(&t, &tok, &uc, "allow", "dev:ann@example.com").status, 200);
    // decided once only
    assert_eq!(approve(&t, &tok, &uc, "deny", "dev:ann@example.com").status, 400);
    t.advance(6_000);
    let r = poll(&t, &dc);
    assert_eq!(r.status, 200, "{}", r.text());
    let session = T::json(&r)["session_token"].as_str().unwrap().to_string();
    let claim = json!({"workspace_id": ws()});
    let r = t.send(bearer(
        Request::new("POST", "/api/workspaces").json(&claim),
        &session,
    ));
    assert_eq!(T::json(&r)["owner_user"], "dev:ann@example.com");
    // handed out once
    t.advance(6_000);
    assert_eq!(poll(&t, &dc).status, 400);
}

#[test]
fn device_flow_deny_and_expiry() {
    let t = T::new(true, false);
    let s = T::json(&start(&t, "1.1.1.1"));
    let (dc, uc) = (
        s["device_code"].as_str().unwrap(),
        s["user_code"].as_str().unwrap(),
    );
    let tok = t.dev_token("ann@example.com");
    assert_eq!(approve(&t, &tok, uc, "deny", "dev:ann@example.com").status, 200);
    let r = poll(&t, dc);
    assert_eq!(
        (r.status, T::json(&r)["error"].clone()),
        (403, json!("forbidden"))
    );
    assert_eq!(poll(&t, dc).status, 400);

    let s = T::json(&start(&t, "1.1.1.1"));
    let (dc, uc) = (
        s["device_code"].as_str().unwrap(),
        s["user_code"].as_str().unwrap(),
    );
    t.advance(601_000);
    assert_eq!(poll(&t, dc).status, 400);
    assert_eq!(
        approve(
            &t,
            &t.dev_token("ann@example.com"),
            uc,
            "allow",
            "dev:ann@example.com"
        )
        .status,
        400
    );
    assert_eq!(poll(&t, "garbage").status, 400);
}

#[test]
fn device_rate_limits() {
    let t = T::new(true, false);
    for _ in 0..crate::device::limits::STARTS_PER_IP {
        assert_eq!(start(&t, "2.2.2.2").status, 200);
    }
    let r = start(&t, "2.2.2.2");
    assert_eq!(r.status, 429);
    assert!(r.header_value("retry-after").is_some());
    assert_eq!(start(&t, "2.2.2.3").status, 200);
    t.advance(crate::device::limits::WINDOW_MS);
    assert_eq!(start(&t, "2.2.2.2").status, 200);

    // wrong codes per account
    let s = T::json(&start(&t, "3.3.3.3"));
    let uc = s["user_code"].as_str().unwrap().to_string();
    let tok = t.dev_token("guess@example.com");
    for _ in 0..crate::device::limits::WRONG_CODES_PER_ACCOUNT {
        let r = t.send(Request::new("GET", "/device?code=BBBB-BBBB").header("cookie", &cookie(&tok)));
        assert_eq!(r.status, 400);
    }
    // blocked now, even for the right code
    let r = t.send(Request::new("GET", &format!("/device?code={uc}")).header("cookie", &cookie(&tok)));
    assert_eq!(r.status, 429);
    assert!(r.text().contains("Too many wrong codes"));
    // another account still can
    let other = t.dev_token("ok@example.com");
    let r = t.send(Request::new("GET", &format!("/device?code={uc}")).header("cookie", &cookie(&other)));
    assert_eq!(r.status, 200);
    // no addresses in the clear in the store
    assert!(t.relay.storage().keys().iter().all(|k| !k.contains("3.3.3.3")));
}

#[test]
fn device_page_forms() {
    let t = T::new(true, false);
    let tok = t.dev_token("ann@example.com");
    let r = t.send(Request::new("GET", "/device").header("cookie", &cookie(&tok)));
    assert!(
        r.text()
            .contains("The code that smurg shows in the terminal of your computer")
    );
    // dev form login sets a cookie and goes back
    let r = t.send(form(
        Request::new("POST", "/auth/dev").header("origin", ISSUER),
        &[
            ("name", "Ann"),
            ("email", "ann@example.com"),
            ("return_to", "/device?code=BCDF-GHJK"),
        ],
    ));
    assert_eq!(r.status, 303);
    assert_eq!(r.header_value("location"), Some("/device?code=BCDF-GHJK"));
    assert!(
        r.header_value("set-cookie")
            .unwrap()
            .starts_with("smurg_session=ey")
    );
    // open redirect refused
    let r = t.send(form(
        Request::new("POST", "/auth/dev").header("origin", ISSUER),
        &[
            ("name", "Ann"),
            ("email", "ann@example.com"),
            ("return_to", "//evil.example/"),
        ],
    ));
    assert_eq!(r.status, 400);
    // cross-origin dev form refused
    let r = t.send(form(
        Request::new("POST", "/auth/dev").header("origin", "http://evil"),
        &[("email", "a@b.c")],
    ));
    assert_eq!(r.status, 403);
    // logout
    let r = t.send(Request::new("POST", "/auth/logout").header("origin", ISSUER));
    assert_eq!(r.status, 303);
    assert!(r.header_value("set-cookie").unwrap().contains("Max-Age=0"));
}

#[test]
fn misc_routes() {
    let t = T::new(false, false);
    let r = t.send(Request::new("GET", &format!("/join/{}", ws())));
    assert_eq!(r.status, 200);
    assert!(r.text().contains("A smurg invite link"));
    assert_eq!(t.send(Request::new("GET", "/join/<script>")).status, 404);
    assert_eq!(t.send(Request::new("GET", "/nope")).status, 404);
    assert_eq!(t.send(Request::new("GET", "/api/device/start")).status, 405);
    let r = t.send(Request::new("GET", "/.well-known/jwks.json"));
    assert_eq!(r.header_value("cache-control"), Some("public, max-age=300"));
    assert_eq!(T::json(&r)["keys"][0]["kty"], "OKP");
    assert_eq!(t.send(Request::new("GET", "/")).status, 200);
    assert_eq!(t.send(Request::new("GET", "/auth/login")).status, 503);
    let big = vec![b'x'; crate::http::MAX_BODY_BYTES + 1];
    assert_eq!(
        t.send(Request::new("POST", "/api/device/poll").body(big)).status,
        413
    );
}

#[test]
fn room_admission() {
    let mut t = T::new(true, false);
    let tok = t.dev_token("ann@example.com");
    let key = x25519_public_key(&[4; 32]);
    let m = MachineId::from_noise_key(&key);
    let path = format!("/ws/{}?key={}", ws(), BASE64_URL_SAFE_NO_PAD.encode(key));
    let admit = |t: &T, req: Request| block_on(t.relay.admit(&req));
    // not claimed yet
    assert_eq!(
        admit(&t, bearer(Request::new("GET", &path), &tok))
            .unwrap_err()
            .status,
        404
    );
    t.send(bearer(
        Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": ws()})),
        &tok,
    ));
    let a = admit(&t, bearer(Request::new("GET", &path), &tok)).unwrap();
    assert_eq!(
        (a.machine, a.account.user.as_str(), a.owner_user.as_str()),
        (m, "dev:ann@example.com", "dev:ann@example.com")
    );
    assert_eq!(a.machine_key, key);
    assert_eq!(admit(&t, Request::new("GET", &path)).unwrap_err().status, 401);
    // ?token= only when enabled
    let qpath = format!("{path}&token={tok}");
    assert_eq!(admit(&t, Request::new("GET", &qpath)).unwrap_err().status, 401);
    let mut cfg = t.relay.config().clone();
    cfg.query_token = true;
    let storage = t.relay.storage().clone();
    t.relay = Relay::new(
        cfg,
        storage,
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(9))),
    );
    assert!(admit(&t, Request::new("GET", &qpath)).is_ok());
    assert_eq!(
        admit(
            &t,
            bearer(Request::new("GET", &format!("/ws/{}?key=zz", ws())), &tok)
        )
        .unwrap_err()
        .status,
        400
    );
    // an old client that still sends ?machine= gets a clear answer
    let old = admit(
        &t,
        bearer(Request::new("GET", &format!("/ws/{}?machine={m}", ws())), &tok),
    )
    .unwrap_err();
    assert_eq!(old.status, 400);
    assert_eq!(T::json(&old)["error"], "protocol_mismatch");
    assert!(T::json(&old)["message"].as_str().unwrap().contains("too old"));
    assert_eq!(
        admit(&t, bearer(Request::new("GET", "/ws/nope?key=00"), &tok))
            .unwrap_err()
            .status,
        404
    );
    // the route itself through handle(): 426 when admitted
    assert_eq!(t.send(bearer(Request::new("GET", &path), &tok)).status, 426);
}

#[test]
fn own_room_admission() {
    let mut t = T::new(true, false);
    let tok = t.dev_token("ann@example.com");
    let ann = UserId::new("dev:ann@example.com").unwrap();
    let key = x25519_public_key(&[4; 32]);
    let m = MachineId::from_noise_key(&key);
    let path = format!("/ws/own?key={}", BASE64_URL_SAFE_NO_PAD.encode(key));
    let admit = |t: &T, req: Request| block_on(t.relay.admit(&req));
    // no claim anywhere: admitted, in the room derived from the account
    let a = admit(&t, bearer(Request::new("GET", &path), &tok)).unwrap();
    assert!(a.own);
    assert_eq!(a.workspace, WorkspaceId::own_room(&ann));
    assert_eq!((a.machine, a.machine_key), (m, key));
    assert_eq!((&a.account.user, &a.owner_user), (&ann, &ann));
    assert!(a.fits_own_room());
    // the claim record of the derived id is never looked up: claiming it changes nothing
    let bob = t.dev_token("bob@example.com");
    let r = t.send(bearer(
        Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": a.workspace})),
        &bob,
    ));
    assert_eq!(r.status, 200);
    let again = admit(&t, bearer(Request::new("GET", &path), &tok)).unwrap();
    assert_eq!((again.own, &again.owner_user), (true, &ann));
    // and the workspace room of that id stays a workspace room, claimed by bob
    let wpath = format!("/ws/{}?key={}", a.workspace, BASE64_URL_SAFE_NO_PAD.encode(key));
    let w = admit(&t, bearer(Request::new("GET", &wpath), &tok)).unwrap();
    assert!(!w.own);
    assert_eq!(w.owner_user.as_str(), "dev:bob@example.com");
    // another account gets its own room
    let b = admit(&t, bearer(Request::new("GET", &path), &bob)).unwrap();
    assert_eq!(b.workspace, WorkspaceId::own_room(&b.account.user));
    assert_ne!(b.workspace, a.workspace);
    // a mixed-up admission does not fit an own room
    let mut wrong = a.clone();
    wrong.owner_user = b.account.user.clone();
    assert!(!wrong.fits_own_room());
    let mut wrong = a.clone();
    wrong.workspace = b.workspace;
    assert!(!wrong.fits_own_room());
    // bearer checks as for a workspace room
    assert_eq!(admit(&t, Request::new("GET", &path)).unwrap_err().status, 401);
    assert_eq!(
        admit(&t, bearer(Request::new("GET", &path), "x.y.z"))
            .unwrap_err()
            .status,
        401
    );
    let qpath = format!("{path}&token={tok}");
    assert_eq!(admit(&t, Request::new("GET", &qpath)).unwrap_err().status, 401);
    let mut cfg = t.relay.config().clone();
    cfg.query_token = true;
    let storage = t.relay.storage().clone();
    t.relay = Relay::new(
        cfg,
        storage,
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(9))),
    );
    assert!(admit(&t, Request::new("GET", &qpath)).unwrap().own);
    // the key as for a workspace room
    assert_eq!(
        admit(&t, bearer(Request::new("GET", "/ws/own?key=zz"), &tok))
            .unwrap_err()
            .status,
        400
    );
    let old = admit(
        &t,
        bearer(Request::new("GET", &format!("/ws/own?machine={m}")), &tok),
    )
    .unwrap_err();
    assert_eq!(
        (old.status, T::json(&old)["error"].clone()),
        (400, json!("protocol_mismatch"))
    );
    // only the exact path: everything else that is no workspace id is still 404
    for bad in ["/ws/ownx", "/ws/own/", "/ws/own/x", "/ws/OWN", "/ws/", "/ws/nope"] {
        let r = admit(
            &t,
            bearer(
                Request::new(
                    "GET",
                    &format!("{bad}?key={}", BASE64_URL_SAFE_NO_PAD.encode(key)),
                ),
                &tok,
            ),
        )
        .unwrap_err();
        assert_eq!(
            (r.status, T::json(&r)["error"].clone()),
            (404, json!("invalid_id")),
            "{bad}"
        );
    }
    // the route itself through handle(): 426 when admitted, 405 for another method
    assert_eq!(t.send(bearer(Request::new("GET", &path), &tok)).status, 426);
    assert_eq!(t.send(bearer(Request::new("POST", &path), &tok)).status, 405);
}

#[test]
fn own_identity_token() {
    let t = T::new(true, false);
    let ann = t.dev_token("ann@example.com");
    let req = json!({"machine_id": MachineId::from_bytes([9; 16])});
    // a bearer is required; the body must be right
    assert_eq!(
        t.send(Request::new("POST", "/api/identity/own").json(&req))
            .status,
        401
    );
    assert_eq!(
        t.send(bearer(Request::new("POST", "/api/identity/own").body("{"), &ann))
            .status,
        400
    );
    assert_eq!(
        t.send(bearer(Request::new("GET", "/api/identity/own"), &ann))
            .status,
        405
    );
    // no claim is needed
    let r = t.send(bearer(Request::new("POST", "/api/identity/own").json(&req), &ann));
    assert_eq!(r.status, 200, "{}", r.text());
    let tok = T::json(&r)["identity_token"].as_str().unwrap().to_string();
    let jwks: Jwks =
        serde_json::from_slice(&t.send(Request::new("GET", "/.well-known/jwks.json")).body).unwrap();
    let user = UserId::new("dev:ann@example.com").unwrap();
    let c: IdentityClaims = jwt_verify_jwks(&tok, &jwks, &own_audience(&user), T0 / 1000).unwrap();
    assert_eq!(c.sub, user);
    assert_eq!(c.aud, "smurg:own:dev:ann@example.com");
    assert_eq!(c.mk, MachineId::from_bytes([9; 16]));
    assert_eq!(c.iss, ISSUER);
    assert_eq!((c.name.as_str(), c.email.as_str()), ("N", "ann@example.com"));
    assert_eq!(c.exp, T0 / 1000 + smurg_proto::relay::IDENTITY_TOKEN_TTL_SECS);
    // it is no token of a workspace, nor of another account's own room
    let ws_of_own = WorkspaceId::own_room(&user);
    assert!(
        jwt_verify_jwks::<IdentityClaims>(&tok, &jwks, &identity_audience(&ws_of_own), T0 / 1000).is_err()
    );
    let bob = UserId::new("dev:bob@example.com").unwrap();
    assert!(jwt_verify_jwks::<IdentityClaims>(&tok, &jwks, &own_audience(&bob), T0 / 1000).is_err());
}

fn location_params(r: &Response) -> Vec<(String, String)> {
    let loc = r.header_value("location").unwrap();
    parse_urlencoded(loc.split_once('?').unwrap().1)
}

fn get<'a>(p: &'a [(String, String)], k: &str) -> &'a str {
    &p.iter().find(|(n, _)| n == k).unwrap().1
}

#[test]
fn google_login() {
    let t = T::new(false, true);
    let r = t.send(Request::new(
        "GET",
        "/auth/login?return_to=%2Fdevice%3Fcode%3DBCDF-GHJK",
    ));
    assert_eq!(r.status, 302);
    let loc = r.header_value("location").unwrap().to_string();
    assert!(loc.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    let p = location_params(&r);
    assert_eq!(get(&p, "client_id"), "cid");
    assert_eq!(get(&p, "redirect_uri"), format!("{ISSUER}/auth/callback"));
    assert_eq!(get(&p, "code_challenge_method"), "S256");
    let (state, nonce, challenge) = (
        get(&p, "state").to_string(),
        get(&p, "nonce").to_string(),
        get(&p, "code_challenge").to_string(),
    );
    let set = r.header_value("set-cookie").unwrap();
    let tx = set.split(';').next().unwrap().to_string();
    assert!(tx.starts_with("smurg_tx="));
    // bad return_to
    assert_eq!(
        t.send(Request::new("GET", "/auth/login?return_to=https://evil"))
            .status,
        400
    );

    // state mismatch
    let r = t.send(Request::new("GET", "/auth/callback?code=c&state=wrong").header("cookie", &tx));
    assert_eq!(r.status, 400);
    // no cookie
    assert_eq!(
        t.send(Request::new(
            "GET",
            &format!("/auth/callback?code=c&state={state}")
        ))
        .status,
        400
    );
    // Google unreachable
    let cb = format!("/auth/callback?code=the-code&state={state}");
    assert_eq!(t.send(Request::new("GET", &cb).header("cookie", &tx)).status, 502);
    // a good answer
    let id_token = crate::oidc::tests::fake_id_token(&json!({
        "iss": "https://accounts.google.com", "aud": "cid", "sub": "42", "exp": T0 / 1000 + 600,
        "nonce": nonce, "email": "g@example.com", "email_verified": true, "name": "Gee"
    }));
    *t.oidc.answer.lock().unwrap() = Some(OutboundResponse {
        status: 200,
        body: serde_json::to_vec(&json!({"id_token": id_token, "access_token": "x"})).unwrap(),
    });
    let r = t.send(Request::new("GET", &cb).header("cookie", &tx));
    assert_eq!(r.status, 303, "{}", r.text());
    assert_eq!(
        r.header_value("location").unwrap(),
        format!("{ISSUER}/device?code=BCDF-GHJK")
    );
    let cookies: Vec<&str> = r
        .headers
        .iter()
        .filter(|(n, _)| n == "set-cookie")
        .map(|(_, v)| v.as_str())
        .collect();
    assert!(cookies.iter().any(|c| c.starts_with("smurg_tx=;")));
    let session = cookies.iter().find(|c| c.starts_with("smurg_session=")).unwrap();
    let session = session
        .split(';')
        .next()
        .unwrap()
        .trim_start_matches("smurg_session=");
    // the PKCE verifier sent to Google matches the challenge
    let seen = t.oidc.seen.lock().unwrap().last().cloned().unwrap();
    let body = parse_urlencoded(&seen.body);
    assert_eq!(get(&body, "code"), "the-code");
    assert_eq!(get(&body, "client_secret"), "csecret");
    let verifier = get(&body, "code_verifier");
    assert_eq!(
        BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        challenge
    );
    assert!(!format!("{seen:?}").contains("csecret"));
    // the cookie session works on /device
    let r = t.send(Request::new("GET", "/device").header("cookie", &cookie(session)));
    assert!(r.text().contains("Gee (g@example.com)"), "{}", r.text());
    // a wrong nonce is refused
    let bad = crate::oidc::tests::fake_id_token(&json!({
        "iss": "https://accounts.google.com", "aud": "cid", "sub": "42", "exp": T0 / 1000 + 600, "nonce": "other"
    }));
    *t.oidc.answer.lock().unwrap() = Some(OutboundResponse {
        status: 200,
        body: serde_json::to_vec(&json!({"id_token": bad})).unwrap(),
    });
    assert_eq!(t.send(Request::new("GET", &cb).header("cookie", &tx)).status, 502);
    // the transaction expires (600 s plus the leeway)
    t.advance(631_000);
    assert_eq!(t.send(Request::new("GET", &cb).header("cookie", &tx)).status, 400);
}

// -------------------------------------------------------------------------------------------------
// The admission proof and the per-account limits

mod admission {
    use super::*;
    use crate::admission::{PROOF_TIMEOUT_MS, PendingProof, ProofOutcome, SocketState};
    use crate::room::{Effect, Frame, Room};
    use crate::router::{Admission, account_limits};
    use smurg_proto::relay::{BYE_REPLACED, BYE_UNAUTHORIZED, Bytes32, MachineMsg, RelayMsg, admission_mac};

    fn user(s: &str) -> UserId {
        UserId::new(s).unwrap()
    }

    fn adm(secret: &[u8; 32], who: &str) -> Admission {
        let key = x25519_public_key(secret);
        Admission {
            workspace: ws(),
            machine: MachineId::from_noise_key(&key),
            machine_key: key,
            account: crate::auth::dev_account(who, &format!("{who}@example.com")).unwrap(),
            owner_user: user("dev:owner@example.com"),
            own: false,
            access: crate::Access::default(),
        }
    }

    /// The challenge's relay key and nonce, as the machine reads them.
    fn read_challenge(e: &Effect) -> ([u8; 32], [u8; 32]) {
        let Effect::Send {
            frame: Frame::Text(t),
            ..
        } = e
        else {
            panic!("not a text frame: {e:?}")
        };
        match RelayMsg::from_json(t).unwrap() {
            RelayMsg::Challenge { relay_key, nonce } => (relay_key.0, nonce.0),
            other => panic!("not a challenge: {other:?}"),
        }
    }

    /// What an honest machine answers.
    fn prove(secret: &[u8; 32], ws: &WorkspaceId, relay_key: &[u8; 32], nonce: &[u8; 32]) -> String {
        let key = x25519_public_key(secret);
        let mac = admission_mac(secret, relay_key, ws, nonce, &key, relay_key).unwrap();
        MachineMsg::Prove { mac: Bytes32(mac) }.to_json().unwrap()
    }

    fn start(conn: u64, a: &Admission) -> (PendingProof, [u8; 32], [u8; 32]) {
        let (p, ch) = PendingProof::new(conn, a, &Counter(AtomicU64::new(conn * 1000)), T0).unwrap();
        let (rk, n) = read_challenge(&ch);
        assert_eq!(rk, p.relay_key.0);
        (p, rk, n)
    }

    fn refused_with_4006(o: &ProofOutcome) {
        let ProofOutcome::Refused(e) = o else {
            panic!("not refused: {o:?}")
        };
        assert!(
            e.iter()
                .any(|x| matches!(x, Effect::Close { code, .. } if *code == BYE_UNAUTHORIZED))
        );
        assert!(e.iter().any(|x| matches!(
            x,
            Effect::Send { frame: Frame::Text(t), .. }
                if matches!(RelayMsg::from_json(t), Ok(RelayMsg::Bye { code: BYE_UNAUTHORIZED, .. }))
        )));
    }

    #[test]
    fn a_correct_proof_admits() {
        let secret = [0x31; 32];
        let a = adm(&secret, "bob");
        let (p, rk, n) = start(1, &a);
        assert_eq!(p.machine(), a.machine);
        let out = p.on_text(&prove(&secret, &ws(), &rk, &n), T0 + 5);
        assert_eq!(
            out,
            ProofOutcome::Proven {
                user: a.account.user.clone(),
                machine: a.machine
            }
        );
        // the secret never shows in Debug
        let dbg = format!("{p:?}");
        assert!(!dbg.contains("relay_secret") && !dbg.contains("nonce"));
    }

    #[test]
    fn wrong_proofs_are_refused() {
        let secret = [0x31; 32];
        let a = adm(&secret, "bob");
        let (p, rk, n) = start(1, &a);
        // a wrong MAC
        let mut bad = n;
        bad[0] ^= 1;
        refused_with_4006(&p.on_text(&prove(&secret, &ws(), &rk, &bad), T0));
        // a proof replayed from another challenge (another nonce and relay key)
        let (_p2, rk2, n2) = start(2, &a);
        assert_ne!(n, n2);
        refused_with_4006(&p.on_text(&prove(&secret, &ws(), &rk2, &n2), T0));
        // a proof for another workspace
        let other = WorkspaceId::from_random_bytes([9; 16]);
        refused_with_4006(&p.on_text(&prove(&secret, &other, &rk, &n), T0));
        // the right id but not the key holder: a key of one's own does not prove someone else's id
        let victim = adm(&[0x31; 32], "mallory");
        let (pv, rkv, nv) = start(3, &victim);
        refused_with_4006(&pv.on_text(&prove(&[0x66; 32], &ws(), &rkv, &nv), T0));
        // too late, even when right
        refused_with_4006(&p.on_text(&prove(&secret, &ws(), &rk, &n), T0 + PROOF_TIMEOUT_MS));
        assert!(p.expired(T0 + PROOF_TIMEOUT_MS) && !p.expired(T0 + PROOF_TIMEOUT_MS - 1));
        refused_with_4006(&ProofOutcome::Refused(p.timed_out()));
    }

    #[test]
    fn frames_before_the_proof_are_dropped() {
        let secret = [0x31; 32];
        let a = adm(&secret, "bob");
        let (p, rk, n) = start(1, &a);
        for junk in [
            r#"{"t":"ping"}"#,
            "not json",
            r#"{"t":"hello"}"#,
            r#"{"t":"prove"}"#,
        ] {
            assert_eq!(p.on_text(junk, T0), ProofOutcome::Ignored);
        }
        // the socket is not in the room: the room drops its frames and tells it nothing
        let mut room = Room::new(a.owner_user.clone());
        let other = room.connect(9, user("dev:owner@example.com"), MachineId::from_bytes([1; 16]));
        assert!(other.accepted.is_some());
        assert!(room.binary(1, vec![0; 20]).is_empty());
        assert!(room.text(1, r#"{"t":"ping"}"#).is_empty());
        let third = room.connect(10, user("dev:carol@example.com"), MachineId::from_bytes([2; 16]));
        assert!(
            third
                .effects
                .iter()
                .all(|e| !matches!(e, Effect::Send { conn: 1, .. }))
        );
        // and it still gets in with a correct proof afterwards
        assert!(matches!(
            p.on_text(&prove(&secret, &ws(), &rk, &n), T0),
            ProofOutcome::Proven { .. }
        ));
    }

    #[test]
    fn pending_state_survives_hibernation() {
        let secret = [0x31; 32];
        let a = adm(&secret, "bob");
        let (p, rk, n) = start(1, &a);
        let stored = serde_json::to_string(&SocketState::Pending(p.clone())).unwrap();
        let SocketState::Pending(back) = serde_json::from_str(&stored).unwrap() else {
            panic!()
        };
        assert_eq!(back, p);
        assert!(matches!(
            back.on_text(&prove(&secret, &ws(), &rk, &n), T0),
            ProofOutcome::Proven { .. }
        ));
    }

    #[test]
    fn a_proven_key_replaces_across_accounts() {
        // a member's machine is connected; the same key proven under another account of its owner
        // (or after the account changed) replaces it; an outsider cannot get here without the key
        let secret = [0x31; 32];
        let first = adm(&secret, "bob");
        let mut room = Room::new(first.owner_user.clone());
        let (p, rk, n) = start(1, &first);
        let ProofOutcome::Proven { user: u1, machine } = p.on_text(&prove(&secret, &ws(), &rk, &n), T0)
        else {
            panic!()
        };
        assert!(room.connect(1, u1, machine).accepted.is_some());
        let second = adm(&secret, "bob2");
        let (p2, rk2, n2) = start(2, &second);
        let ProofOutcome::Proven {
            user: u2,
            machine: m2,
        } = p2.on_text(&prove(&secret, &ws(), &rk2, &n2), T0)
        else {
            panic!()
        };
        assert_eq!(m2, machine);
        let c = room.connect(2, u2, m2);
        assert!(c.accepted.is_some());
        assert!(
            c.effects
                .iter()
                .any(|e| matches!(e, Effect::Close { conn: 1, code, .. } if *code == BYE_REPLACED))
        );
        assert_eq!(room.conn_of(&machine), Some(2));
    }

    #[test]
    fn room_requests_are_rate_limited_per_account_and_workspace() {
        let t = T::new(true, false);
        let tok = t.dev_token("mallory@example.com");
        let member = t.dev_token("ann@example.com");
        let r = t.send(bearer(
            Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": ws()})),
            &tok,
        ));
        assert_eq!(r.status, 200);
        let key = x25519_public_key(&[5; 32]);
        let path = format!("/ws/{}?key={}", ws(), BASE64_URL_SAFE_NO_PAD.encode(key));
        let admit = |tk: &str| block_on(t.relay.admit(&bearer(Request::new("GET", &path), tk)));
        // failed proofs block that account in that workspace, not others
        let mallory = admit(&tok).unwrap().account.user;
        for _ in 0..account_limits::FAILED_PROOFS_PER_ACCOUNT_WORKSPACE {
            block_on(t.relay.note_failed_proof(&mallory, &ws())).unwrap();
        }
        let r = admit(&tok).unwrap_err();
        assert_eq!(r.status, 429);
        assert!(r.header_value("retry-after").is_some());
        assert!(
            T::json(&r)["message"]
                .as_str()
                .unwrap()
                .contains("failed admission proofs")
        );
        assert!(admit(&member).is_ok());
        t.advance(crate::device::limits::WINDOW_MS);
        assert!(admit(&tok).is_ok());
        // attempts
        let mut ok = 0;
        while admit(&member).is_ok() {
            ok += 1;
            assert!(ok <= account_limits::ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE);
        }
        assert_eq!(ok, account_limits::ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE);
        assert_eq!(admit(&member).unwrap_err().status, 429);
        assert!(admit(&tok).is_ok());
    }

    #[test]
    fn own_room_proof_and_limits() {
        let t = T::new(true, false);
        let tok = t.dev_token("ann@example.com");
        let other = t.dev_token("bob@example.com");
        let secret = [5; 32];
        let key = x25519_public_key(&secret);
        let path = format!("/ws/own?key={}", BASE64_URL_SAFE_NO_PAD.encode(key));
        let admit = |tk: &str| block_on(t.relay.admit(&bearer(Request::new("GET", &path), tk)));
        // the proof is made over the derived id, as the machine computes it
        let a = admit(&tok).unwrap();
        let own_id = WorkspaceId::own_room(&a.account.user);
        let (p, rk, n) = start(1, &a);
        assert_eq!(p.workspace, own_id);
        refused_with_4006(&p.on_text(&prove(&secret, &ws(), &rk, &n), T0));
        assert_eq!(
            p.on_text(&prove(&secret, &own_id, &rk, &n), T0),
            ProofOutcome::Proven {
                user: a.account.user.clone(),
                machine: a.machine
            }
        );
        // failed proofs block that account's own room, not another account's
        for _ in 0..account_limits::FAILED_PROOFS_PER_ACCOUNT_WORKSPACE {
            block_on(t.relay.note_failed_proof(&a.account.user, &a.workspace)).unwrap();
        }
        let r = admit(&tok).unwrap_err();
        assert_eq!(r.status, 429);
        assert!(r.header_value("retry-after").is_some());
        assert!(admit(&other).is_ok());
        t.advance(crate::device::limits::WINDOW_MS);
        // attempts: 120 per account and room per window (one used above, before the block)
        let mut ok = 0;
        while admit(&tok).is_ok() {
            ok += 1;
            assert!(ok <= account_limits::ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE);
        }
        assert_eq!(ok, account_limits::ROOM_ATTEMPTS_PER_ACCOUNT_WORKSPACE);
        assert_eq!(admit(&tok).unwrap_err().status, 429);
        assert!(admit(&other).is_ok());
    }

    #[test]
    fn own_identity_tokens_share_the_window() {
        let t = T::new(true, false);
        let tok = t.dev_token("ann@example.com");
        let id = WorkspaceId::from_random_bytes([0x44; 16]);
        assert_eq!(
            t.send(bearer(
                Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": id})),
                &tok,
            ))
            .status,
            200
        );
        let mk = MachineId::from_bytes([1; 16]);
        let ident = || {
            t.send(bearer(
                Request::new("POST", "/api/identity").json(&json!({"workspace_id": id, "machine_id": mk})),
                &tok,
            ))
        };
        let own = || {
            t.send(bearer(
                Request::new("POST", "/api/identity/own").json(&json!({"machine_id": mk})),
                &tok,
            ))
        };
        let half = account_limits::IDENTITY_TOKENS_PER_ACCOUNT / 2;
        for _ in 0..half {
            assert_eq!(ident().status, 200);
        }
        for _ in half..account_limits::IDENTITY_TOKENS_PER_ACCOUNT {
            assert_eq!(own().status, 200);
        }
        for r in [own(), ident()] {
            assert_eq!(r.status, 429);
            assert!(r.header_value("retry-after").is_some());
            assert!(
                T::json(&r)["message"]
                    .as_str()
                    .unwrap()
                    .contains("identity tokens")
            );
        }
        // another account is not affected
        let other = t.dev_token("bob@example.com");
        assert_eq!(
            t.send(bearer(
                Request::new("POST", "/api/identity/own").json(&json!({"machine_id": mk})),
                &other,
            ))
            .status,
            200
        );
        t.advance(crate::device::limits::WINDOW_MS);
        assert_eq!(own().status, 200);
    }

    #[test]
    fn claims_and_identity_tokens_are_capped_per_account() {
        let t = T::new(true, false);
        let tok = t.dev_token("ann@example.com");
        let claim = |i: u32| {
            let mut b = [0u8; 16];
            b[..4].copy_from_slice(&i.to_le_bytes());
            let id = WorkspaceId::from_random_bytes(b);
            (
                id,
                t.send(bearer(
                    Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": id})),
                    &tok,
                )),
            )
        };
        for i in 0..account_limits::CLAIMS_PER_ACCOUNT {
            assert_eq!(claim(i).1.status, 200, "claim {i}");
        }
        // claiming one already held still answers 200 and does not count
        assert_eq!(claim(0).1.status, 200);
        let (_, r) = claim(10_000);
        assert_eq!(r.status, 403);
        assert!(T::json(&r)["message"].as_str().unwrap().contains("50 workspaces"));
        // another account is not affected
        let other = t.dev_token("bob@example.com");
        let r = t.send(bearer(
            Request::new("POST", "/api/workspaces")
                .json(&json!({"workspace_id": WorkspaceId::from_random_bytes([0xee; 16])})),
            &other,
        ));
        assert_eq!(r.status, 200);
        // identity tokens
        let (id, _) = claim(0);
        let ident = || {
            t.send(bearer(
                Request::new("POST", "/api/identity")
                    .json(&json!({"workspace_id": id, "machine_id": MachineId::from_bytes([1; 16])})),
                &tok,
            ))
        };
        for _ in 0..account_limits::IDENTITY_TOKENS_PER_ACCOUNT {
            assert_eq!(ident().status, 200);
        }
        let r = ident();
        assert_eq!(r.status, 429);
        assert!(
            T::json(&r)["message"]
                .as_str()
                .unwrap()
                .contains("identity tokens")
        );
        t.advance(crate::device::limits::WINDOW_MS);
        assert_eq!(ident().status, 200);
    }
}

// ---------------------------------------------------------------------------------------------------
// The web app: the browser's login from an allowed origin, codes

const WEB: &str = "http://web.test";
// An invite link is https, or of a loopback relay.
const WEB_ISSUER: &str = "http://localhost:9";

fn web_relay() -> T {
    let mut t = T::new(true, false);
    let mut c = t.relay.config().clone();
    c.issuer = WEB_ISSUER.into();
    c.web_origins = RelayConfig::parse_web_origins(&format!(" {WEB}/ , nonsense,"));
    let now = t.clock.clone();
    t.relay = Relay::new(
        c,
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    );
    t
}

fn with_cookie(req: Request, token: &str, origin: &str) -> Request {
    req.header("cookie", &format!("smurg_session={token}"))
        .header("origin", origin)
}

fn link_of(w: &WorkspaceId, seed: u8) -> String {
    let key = SigningKey::from_bytes(&[seed; 32]).verifying_key();
    smurg_proto::invite::Invite::new(WEB_ISSUER, *w, &key, [seed; smurg_proto::invite::SECRET_LEN])
        .unwrap()
        .to_link()
}

#[test]
fn only_the_web_app_may_use_the_browsers_login() {
    let t = web_relay();
    let tok = t.dev_token("ada@x.test");
    let me = t.send(with_cookie(Request::new("GET", "/api/me"), &tok, WEB));
    assert_eq!(me.status, 200, "{}", me.text());
    assert_eq!(T::json(&me)["email"], "ada@x.test");
    assert_eq!(me.header_value("access-control-allow-origin"), Some(WEB));
    assert_eq!(me.header_value("access-control-allow-credentials"), Some("true"));
    let keys = t.send(Request::new("GET", smurg_proto::relay::paths::JWKS).header("origin", WEB));
    assert_eq!(keys.header_value("access-control-allow-origin"), Some(WEB));
    let keys = t.send(Request::new("GET", smurg_proto::relay::paths::JWKS));
    assert_eq!(keys.header_value("access-control-allow-origin"), Some("*"));
    // Another site, no origin at all, and the room socket of another site: the cookie counts for nothing.
    for origin in [
        "http://evil.test",
        "http://web.test.evil.test",
        "null",
        WEB_ISSUER,
    ] {
        let r = t.send(with_cookie(Request::new("GET", "/api/me"), &tok, origin));
        assert_eq!(r.status, 401, "{origin}");
        assert_eq!(r.header_value("access-control-allow-origin"), None);
    }
    let bare = Request::new("GET", "/api/me").header("cookie", &format!("smurg_session={tok}"));
    assert_eq!(t.send(bare).status, 401);
    let key = smurg_proto::relay::Bytes32([9; 32]).to_base64url();
    let room = format!("/ws/own?key={key}");
    let a = |origin| {
        block_on(
            t.relay
                .admit(&with_cookie(Request::new("GET", &room), &tok, origin)),
        )
    };
    assert_eq!(a(WEB).unwrap().account.email, "ada@x.test");
    assert_eq!(a("http://evil.test").unwrap_err().status, 401);
    // Not logged in: the page can read the 401.
    let r = t.send(Request::new("GET", "/api/me").header("origin", WEB));
    assert_eq!(
        (r.status, r.header_value("access-control-allow-origin")),
        (401, Some(WEB))
    );
    // The preflight.
    let p = t.send(Request::new("OPTIONS", "/api/identity").header("origin", WEB));
    assert_eq!(p.status, 204);
    assert_eq!(
        p.header_value("access-control-allow-headers"),
        Some("content-type")
    );
    let p = t.send(Request::new("OPTIONS", "/api/identity").header("origin", "http://evil.test"));
    assert_eq!(p.header_value("access-control-allow-origin"), None);
    // Logging out from the page clears the cookie.
    let out = t.send(with_cookie(Request::new("POST", "/auth/logout"), &tok, WEB));
    assert_eq!(out.status, 200);
    assert!(out.header_value("set-cookie").unwrap().contains("Max-Age=0"));
    let out = t.send(with_cookie(
        Request::new("POST", "/auth/logout"),
        &tok,
        "http://evil.test",
    ));
    assert_eq!(out.status, 403);
}

#[test]
fn a_login_returns_to_the_web_app_and_nowhere_else() {
    let t = web_relay();
    let page = t.send(Request::new(
        "GET",
        "/auth/web?return_to=http%3A%2F%2Fweb.test%2Fjoin%2Fx",
    ));
    assert_eq!(page.status, 200);
    assert!(page.text().contains("http://web.test/join/x"));
    let csp = page.header_value("content-security-policy").unwrap();
    assert!(csp.contains("form-action 'self' http://web.test;"), "{csp}");
    let form = |to: &str| {
        t.send(
            Request::new("POST", "/auth/dev")
                .header("origin", WEB_ISSUER)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(crate::http::encode_urlencoded(&[
                    ("return_to", to),
                    ("name", "Ada"),
                    ("email", "ada@x.test"),
                ])),
        )
    };
    let r = form("http://web.test/a?b=1");
    assert_eq!(
        (r.status, r.header_value("location")),
        (303, Some("http://web.test/a?b=1"))
    );
    for bad in [
        "http://evil.test/",
        "http://web.test.evil.test/",
        "http://web.test@evil.test/",
        "http://web.test:99/",
        "//evil.test",
    ] {
        assert_eq!(form(bad).status, 400, "{bad}");
        let q = crate::http::percent_encode(bad);
        assert_eq!(
            t.send(Request::new("GET", &format!("/auth/web?return_to={q}")))
                .status,
            400
        );
    }
}

#[test]
fn workspace_codes() {
    let t = web_relay();
    let (ada, bob) = (t.dev_token("ada@x.test"), t.dev_token("bob@x.test"));
    let post = |path: &str, tok: &str, v: Value| t.send(bearer(Request::new("POST", path), tok).json(&v));
    let link = link_of(&ws(), 1);
    assert_eq!(
        post("/api/codes", &ada, json!({ "link": link })).status,
        404,
        "not claimed yet"
    );
    assert_eq!(
        post("/api/workspaces", &ada, json!({"workspace_id": ws()})).status,
        200
    );
    assert_eq!(post("/api/codes", &bob, json!({ "link": link })).status, 403);
    let elsewhere = link.replace("localhost:9", "localhost:99");
    assert_eq!(post("/api/codes", &ada, json!({ "link": elsewhere })).status, 400);
    let r = post("/api/codes", &ada, json!({ "link": link }));
    assert_eq!(r.status, 200, "{}", r.text());
    let code = T::json(&r)["code"].as_str().unwrap().to_string();
    assert_eq!(T::json(&r)["page"], WEB);
    let get = |tok: &str, what: &str| t.send(bearer(Request::new("GET", &format!("/api/codes/{what}")), tok));
    // By the code as people type it, and by the workspace's id; only when logged in.
    for what in [
        code.clone(),
        code.to_lowercase().replace('-', "%20"),
        ws().to_string(),
    ] {
        let r = get(&bob, &what);
        assert_eq!(r.status, 200, "{what}");
        assert_eq!(T::json(&r)["link"], link);
    }
    assert_eq!(
        t.send(Request::new("GET", &format!("/api/codes/{code}"))).status,
        401
    );
    // A new code ends the old one.
    let second = link_of(&ws(), 2);
    let r = post("/api/codes", &ada, json!({ "link": second }));
    let code2 = T::json(&r)["code"].as_str().unwrap().to_string();
    assert_ne!(code, code2);
    assert_eq!(get(&bob, &code).status, 404);
    assert_eq!(T::json(&get(&bob, &ws().to_string()))["link"], second);
    assert_eq!(
        post("/api/codes/remove", &bob, json!({"workspace_id": ws()})).status,
        403
    );
    assert_eq!(
        post("/api/codes/remove", &ada, json!({"workspace_id": ws()})).status,
        200
    );
    assert_eq!(get(&ada, &code2).status, 404);
    assert_eq!(get(&ada, &ws().to_string()).status, 404);
    // Guessing is limited, and a blocked account is refused before the lookup.
    let r = post("/api/codes", &ada, json!({ "link": link }));
    let code = T::json(&r)["code"].as_str().unwrap().to_string();
    let eve = t.dev_token("eve@x.test");
    for _ in 0..crate::router::account_limits::WRONG_WORKSPACE_CODES_PER_ACCOUNT {
        assert_eq!(get(&eve, "BCDF-GHJK").status, 404);
    }
    assert_eq!(get(&eve, &code).status, 429);
    assert_eq!(get(&bob, &code).status, 200);
    // The invite link opens in the web app (the browser keeps what follows `#`).
    let j = t.send(Request::new("GET", &format!("/join/{}", ws())));
    assert_eq!(j.status, 302);
    assert_eq!(
        j.header_value("location"),
        Some(format!("{WEB}/join/{}", ws()).as_str())
    );
}

// -------------------------------------------------------------------------------------------------
// What the relay counts (crate::stats)

use crate::stats::{ACCOUNTS_KEY, Event, Kind, MemoryStats, account_key, subject};

/// A relay with the web app's origin that counts into the returned list.
fn counting_relay() -> (T, MemoryStats) {
    let mut t = web_relay();
    let stats = MemoryStats::default();
    let now = t.clock.clone();
    t.relay = Relay::new(
        t.relay.config().clone(),
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    )
    .with_stats(Box::new(stats.clone()));
    (t, stats)
}

fn kinds(events: &[Event]) -> Vec<&'static str> {
    events.iter().map(|e| e.kind.name()).collect()
}

#[test]
fn a_relay_without_a_sink_counts_and_stores_nothing() {
    let t = web_relay();
    let tok = t.dev_token("ann@x.test");
    t.send(bearer(
        Request::new("POST", "/api/workspaces").json(&json!({"workspace_id": ws()})),
        &tok,
    ));
    let key = BASE64_URL_SAFE_NO_PAD.encode(x25519_public_key(&[4; 32]));
    assert!(
        block_on(t.relay.admit(&bearer(
            Request::new("GET", &format!("/ws/{}?key={key}", ws())),
            &tok
        )))
        .is_ok()
    );
    let keys = t.relay.storage().keys();
    assert!(
        !keys
            .iter()
            .any(|k| k.starts_with("account:") || k.starts_with("stats:")),
        "{keys:?}"
    );
}

#[test]
fn accounts_are_counted_once_and_only_as_hashes() {
    let (t, stats) = counting_relay();
    let ann = t.dev_token("ann@x.test");
    t.dev_token("ann@x.test");
    t.dev_token("bob@x.test");
    let e = stats.events();
    assert_eq!(kinds(&e), ["login", "login", "login"]);
    let ann_hash = subject("account", "dev:ann@x.test");
    assert_eq!(
        (e[0].account.as_str(), e[0].detail, e[0].first, e[0].accounts),
        (ann_hash.as_str(), "dev", true, Some(1))
    );
    // the same account again: not new, and the login still tells how many accounts there are
    assert_eq!((e[1].first, e[1].accounts), (false, Some(1)));
    assert_eq!((e[2].first, e[2].accounts), (true, Some(2)));
    assert_ne!(e[2].account, ann_hash);
    // what is stored: the day under the hash, and the number
    let storage = t.relay.storage();
    assert_eq!(
        block_on(crate::platform::Storage::get(storage, &account_key(&ann_hash))).unwrap(),
        Some(format!(r#"{{"first":"{}"}}"#, crate::stats::day_of(T0)))
    );
    assert_eq!(
        block_on(crate::platform::Storage::get(storage, ACCOUNTS_KEY)).unwrap(),
        Some("2".into())
    );
    // no event and no key names the account
    let all = format!("{:?} {:?}", stats.events(), storage.keys());
    assert!(
        !all.contains("ann@x.test") && !all.contains("bob@x.test"),
        "{all}"
    );
    let _ = ann;
}

#[test]
fn connections_workspaces_codes_and_joins_are_counted() {
    let (t, stats) = counting_relay();
    let (ann, bob) = (t.dev_token("ann@x.test"), t.dev_token("bob@x.test"));
    let post = |path: &str, tok: &str, v: Value| {
        t.send(
            bearer(Request::new("POST", path), tok)
                .header("user-agent", "smurg/0.11.0")
                .json(&v),
        )
    };
    let before = stats.events().len();
    // a workspace: counted when it is new, not when the same account claims it again
    assert_eq!(
        post("/api/workspaces", &ann, json!({"workspace_id": ws()})).status,
        200
    );
    assert_eq!(
        post("/api/workspaces", &ann, json!({"workspace_id": ws()})).status,
        200
    );
    assert_eq!(
        post("/api/workspaces", &bob, json!({"workspace_id": ws()})).status,
        409
    );
    // a code, a wrong code (not counted), and the code typed by somebody else
    let r = post("/api/codes", &ann, json!({ "link": link_of(&ws(), 1) }));
    let code = T::json(&r)["code"].as_str().unwrap().to_string();
    assert_eq!(
        t.send(bearer(Request::new("GET", "/api/codes/BCDF-GHJK"), &bob))
            .status,
        404
    );
    assert_eq!(
        t.send(with_cookie(
            Request::new("GET", &format!("/api/codes/{code}")),
            &bob,
            WEB
        ))
        .status,
        200
    );
    // connections: the owner's computer, a member's browser page, the room of one's own computers;
    // a refused one and the plain (not upgrading) route are not counted
    let key = x25519_public_key(&[4; 32]);
    let k = BASE64_URL_SAFE_NO_PAD.encode(key);
    let room = format!("/ws/{}?key={k}", ws());
    let admit = |req: Request| block_on(t.relay.admit(&req));
    assert!(admit(bearer(Request::new("GET", &room), &ann)).is_ok());
    assert!(admit(with_cookie(Request::new("GET", &room), &bob, WEB)).is_ok());
    assert!(admit(bearer(Request::new("GET", &format!("/ws/own?key={k}")), &bob)).is_ok());
    assert_eq!(admit(Request::new("GET", &room)).unwrap_err().status, 401);
    assert_eq!(t.send(bearer(Request::new("GET", &room), &ann)).status, 426);

    let e = stats.events()[before..].to_vec();
    assert_eq!(
        kinds(&e),
        ["workspace", "code", "join", "connect", "connect", "connect"]
    );
    let w = subject("workspace", &ws().to_string());
    let m = subject("machine", &MachineId::from_noise_key(&key).to_string());
    let (ann_hash, bob_hash) = (
        subject("account", "dev:ann@x.test"),
        subject("account", "dev:bob@x.test"),
    );
    assert_eq!(
        (
            e[0].account.as_str(),
            e[0].workspace.as_str(),
            e[0].client,
            e[0].version.as_str()
        ),
        (ann_hash.as_str(), w.as_str(), "computer", "0.11.0")
    );
    assert_eq!((e[1].kind, e[1].workspace.as_str()), (Kind::Code, w.as_str()));
    assert_eq!(
        (e[2].account.as_str(), e[2].workspace.as_str(), e[2].client),
        (bob_hash.as_str(), w.as_str(), "browser")
    );
    assert_eq!(
        (
            e[3].detail,
            e[3].client,
            e[3].workspace.as_str(),
            e[3].machine.as_str()
        ),
        ("owner", "computer", w.as_str(), m.as_str())
    );
    assert_eq!(
        (e[4].detail, e[4].client, e[4].account.as_str()),
        ("member", "browser", bob_hash.as_str())
    );
    assert_eq!((e[5].detail, e[5].workspace.as_str()), ("own", ""));
    // the accounts were already known from their logins
    assert!(e.iter().all(|e| !e.first && e.accounts.is_none()));
    // nothing in the clear
    let all = format!("{e:?}");
    assert!(
        !all.contains(&ws().to_string()) && !all.contains("x.test"),
        "{all}"
    );
}

#[test]
fn an_account_that_only_connects_is_counted_too() {
    // An account whose login is older than the counting: its first connection notes it.
    let t = web_relay();
    let tok = t.dev_token("old@x.test");
    let stats = MemoryStats::default();
    let now = t.clock.clone();
    let relay = Relay::new(
        t.relay.config().clone(),
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    )
    .with_stats(Box::new(stats.clone()));
    let k = BASE64_URL_SAFE_NO_PAD.encode(x25519_public_key(&[4; 32]));
    let own = bearer(Request::new("GET", &format!("/ws/own?key={k}")), &tok);
    assert!(block_on(relay.admit(&own)).is_ok());
    assert!(block_on(relay.admit(&own)).is_ok());
    let e = stats.events();
    assert_eq!(
        (e[0].kind, e[0].first, e[0].accounts),
        (Kind::Connect, true, Some(1))
    );
    assert_eq!((e[1].first, e[1].accounts), (false, None));
}

#[test]
fn a_google_login_and_a_computers_login_are_counted() {
    let (mut t, stats) = counting_relay();
    let mut c = t.relay.config().clone();
    c.google = Some(GoogleConfig::new("cid", "csecret"));
    c.dev_login = false;
    let now = t.clock.clone();
    t.relay = Relay::new(
        c,
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    )
    .with_stats(Box::new(stats.clone()));
    let r = t.send(Request::new("GET", "/auth/login?return_to=%2Fdevice"));
    let p = location_params(&r);
    let (state, nonce) = (get(&p, "state").to_string(), get(&p, "nonce").to_string());
    let tx = r
        .header_value("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let cb = format!("/auth/callback?code=the-code&state={state}");
    // a failed login is not counted
    assert_eq!(t.send(Request::new("GET", &cb).header("cookie", &tx)).status, 502);
    assert!(stats.events().is_empty());
    let id_token = crate::oidc::tests::fake_id_token(&json!({
        "iss": "https://accounts.google.com", "aud": "cid", "sub": "42", "exp": T0 / 1000 + 600,
        "nonce": nonce, "email": "g@example.com", "email_verified": true, "name": "Gee"
    }));
    *t.oidc.answer.lock().unwrap() = Some(OutboundResponse {
        status: 200,
        body: serde_json::to_vec(&json!({"id_token": id_token, "access_token": "x"})).unwrap(),
    });
    let r = t.send(Request::new("GET", &cb).header("cookie", &tx));
    assert_eq!(r.status, 303, "{}", r.text());
    let session = r
        .headers
        .iter()
        .filter(|(n, _)| n == "set-cookie")
        .find_map(|(_, v)| v.strip_prefix("smurg_session="))
        .and_then(|v| v.split(';').next())
        .unwrap()
        .to_string();
    // the computer's login: started, allowed in the browser, handed out
    let s = T::json(&start(&t, "10.0.0.1"));
    let (dc, uc) = (
        s["device_code"].as_str().unwrap().to_string(),
        s["user_code"].as_str().unwrap().to_string(),
    );
    let allowed = t.send(form(
        Request::new("POST", "/device")
            .header("origin", WEB_ISSUER)
            .header("cookie", &cookie(&session)),
        &[("code", &uc), ("account", "google:42"), ("decision", "allow")],
    ));
    assert_eq!(allowed.status, 200, "{}", allowed.text());
    assert_eq!(poll(&t, &dc).status, 200);
    let e = stats.events();
    assert_eq!(kinds(&e), ["login", "device"]);
    let g = subject("account", "google:42");
    assert_eq!(
        (
            e[0].account.as_str(),
            e[0].detail,
            e[0].client,
            e[0].first,
            e[0].accounts
        ),
        (g.as_str(), "google", "browser", true, Some(1))
    );
    assert_eq!(
        (e[1].account.as_str(), e[1].client, e[1].first),
        (g.as_str(), "computer", false)
    );
    let all = format!("{e:?}");
    assert!(!all.contains("g@example.com") && !all.contains("Gee"), "{all}");
}

// -------------------------------------------------------------------------------------------------
// The addresses of the people who log in (crate::contacts)

use crate::contacts::{
    Contact, ContactsConfig, contact_id, country_of, forget, gets_news, language_of, sync,
};
use crate::platform::{BoxFuture, JsonApi, Storage};

const POLICY: &str = "https://smurg.test/privacy/";

/// A mailing service in memory: address to contact, with the requests it saw.
#[derive(Default)]
struct FakeMail {
    people: Mutex<std::collections::BTreeMap<String, Value>>,
    seen: Mutex<Vec<String>>,
    /// Every request is answered with this status instead.
    down: Mutex<Option<u16>>,
}

impl FakeMail {
    fn answer(&self, method: &str, path: &str, body: Option<Value>) -> OutboundResponse {
        self.seen.lock().unwrap().push(format!("{method} {path}"));
        let ok = |status: u16, v: Value| OutboundResponse {
            status,
            body: serde_json::to_vec(&v).unwrap(),
        };
        if let Some(s) = *self.down.lock().unwrap() {
            return ok(s, json!({}));
        }
        let mut people = self.people.lock().unwrap();
        let who = crate::http::percent_decode(path.strip_prefix("/contacts/").unwrap_or(""));
        match method {
            "POST" => {
                let b = body.unwrap();
                let mail = b["email"].as_str().unwrap().to_string();
                people.insert(mail, b);
                ok(201, json!({"id": "c"}))
            }
            "DELETE" => ok(if people.remove(&who).is_some() { 200 } else { 404 }, json!({})),
            _ => match people.get_mut(&who) {
                None => ok(404, json!({})),
                Some(p) => {
                    for (k, v) in body.as_ref().and_then(Value::as_object).into_iter().flatten() {
                        p[k] = v.clone();
                    }
                    ok(200, p.clone())
                }
            },
        }
    }
    fn person(&self, email: &str) -> Option<Value> {
        self.people.lock().unwrap().get(email).cloned()
    }
    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl JsonApi for FakeMail {
    fn request(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
        _once: Option<String>,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>> {
        let r = self.answer(method, &path, body);
        Box::pin(async move { Ok(r) })
    }
}

/// A relay with Google and the web app that keeps contacts (or, without `keeps`, none).
fn contact_relay(keeps: bool, forget: Vec<String>) -> T {
    let mut t = web_relay();
    let mut c = t.relay.config().clone();
    c.google = Some(GoogleConfig::new("cid", "csecret"));
    c.dev_login = false;
    c.contacts = keeps.then(|| ContactsConfig {
        privacy_url: POLICY.into(),
        forget,
    });
    let now = t.clock.clone();
    t.relay = Relay::new(
        c,
        MemoryStorage::new(move || now.load(Ordering::SeqCst)),
        t.oidc.clone(),
        Box::new(FakeClock(t.clock.clone())),
        Box::new(Counter(AtomicU64::new(1))),
    );
    t
}

/// A Google login of account `sub` that started at `start`.
fn log_in(t: &T, start: &str, sub: &str, email: &str, headers: &[(&str, &str)]) {
    let r = t.send(Request::new("GET", start));
    assert_eq!(r.status, 302, "{}", r.text());
    let p = location_params(&r);
    let tx = r
        .header_value("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let id_token = crate::oidc::tests::fake_id_token(&json!({
        "iss": "https://accounts.google.com", "aud": "cid", "sub": sub, "exp": T0 / 1000 + 600,
        "nonce": get(&p, "nonce"), "email": email, "email_verified": true, "name": "Gee"
    }));
    *t.oidc.answer.lock().unwrap() = Some(OutboundResponse {
        status: 200,
        body: serde_json::to_vec(&json!({"id_token": id_token})).unwrap(),
    });
    let mut req = Request::new(
        "GET",
        &format!("/auth/callback?code=c&state={}", get(&p, "state")),
    )
    .header("cookie", &tx);
    for (n, v) in headers {
        req = req.header(n, v);
    }
    assert_eq!(t.send(req).status, 303);
}

const TOLD: &str = "/auth/web?return_to=%2Fdevice&notice=1";

fn kept(t: &T, sub: &str) -> Option<Contact> {
    let key = format!("contact:{}", contact_id(&format!("google:{sub}")));
    block_on(t.relay.storage().get(&key))
        .unwrap()
        .map(|v| serde_json::from_str(&v).unwrap())
}

fn run(t: &T, m: &FakeMail) -> crate::contacts::Synced {
    let now = t.clock.load(Ordering::SeqCst);
    block_on(sync(t.relay.storage(), m, Some("news"), now, 10)).unwrap()
}

#[test]
fn an_address_is_kept_only_from_a_login_that_said_so() {
    let t = contact_relay(true, vec![]);
    log_in(&t, "/auth/web?return_to=%2Fdevice", "1", "a@example.com", &[]);
    assert_eq!(kept(&t, "1"), None, "a page from before the notice");
    log_in(
        &t,
        TOLD,
        "1",
        "a@example.com",
        &[
            ("accept-language", "zh-TW,zh;q=0.9,en;q=0.8"),
            ("cf-ipcountry", "TW"),
        ],
    );
    let c = kept(&t, "1").unwrap();
    assert_eq!(
        (
            c.email.as_str(),
            c.name.as_str(),
            c.language.as_str(),
            c.country.as_str()
        ),
        ("a@example.com", "Gee", "zh-TW", "TW")
    );
    assert_eq!(c.since, crate::stats::day_of(T0));
    // no key names the person, and the id is not the one of the statistics
    let keys = format!("{:?}", t.relay.storage().keys());
    assert!(
        !keys.contains("example.com") && !keys.contains(&subject("account", "google:1")),
        "{keys}"
    );

    let none = contact_relay(false, vec![]);
    log_in(&none, TOLD, "1", "a@example.com", &[]);
    assert!(
        !none
            .relay
            .storage()
            .keys()
            .iter()
            .any(|k| k.starts_with("contact"))
    );
}

#[test]
fn the_login_page_says_that_the_address_is_kept() {
    let t = contact_relay(true, vec![]);
    let r = t.send(Request::new("GET", "/device"));
    assert!(
        r.text().contains(POLICY) && r.text().contains("We keep your email"),
        "{}",
        r.text()
    );
    assert!(
        r.text().contains("return_to=%2Fdevice&amp;notice=1"),
        "{}",
        r.text()
    );
    let zh = t.send(Request::new("GET", "/device").header("accept-language", "zh-TW"));
    assert!(zh.text().contains("登入即同意") && zh.text().contains(POLICY));
    let none = contact_relay(false, vec![]).send(Request::new("GET", "/device"));
    assert!(
        !none.text().contains("notice=1") && !none.text().contains("email"),
        "{}",
        none.text()
    );
}

#[test]
fn contacts_reach_the_mailing_service_once_and_never_resubscribe() {
    let t = contact_relay(true, vec![]);
    let m = FakeMail::default();
    // two people log in while no service is set up; the first sync takes both
    log_in(&t, TOLD, "1", "a+b@example.com", &[("cf-ipcountry", "TW")]);
    log_in(&t, TOLD, "2", "d@example.com", &[("cf-ipcountry", "DE")]);
    assert_eq!(run(&t, &m).sent, 2);
    let a = m.person("a+b@example.com").unwrap();
    assert_eq!(a["segments"], json!([{"id": "news"}]));
    assert_eq!(a["properties"]["account"], json!(contact_id("google:1")));
    assert!(a.get("unsubscribed").is_none());
    assert!(
        m.person("d@example.com").unwrap().get("segments").is_none(),
        "Germany: no news"
    );
    // nothing new: no request at all, also after another login
    let n = m.requests();
    log_in(&t, TOLD, "1", "a+b@example.com", &[("cf-ipcountry", "TW")]);
    assert_eq!((run(&t, &m).sent, m.requests()), (0, n));
    // they unsubscribe at the service, then change their language, then their address
    m.people.lock().unwrap().get_mut("a+b@example.com").unwrap()["unsubscribed"] = json!(true);
    log_in(&t, TOLD, "1", "a+b@example.com", &[("accept-language", "zh")]);
    assert_eq!(run(&t, &m).sent, 1);
    let a = m.person("a+b@example.com").unwrap();
    assert_eq!(
        (&a["unsubscribed"], &a["properties"]["language"]),
        (&json!(true), &json!("zh-TW"))
    );
    assert_eq!(
        a["properties"]["country"],
        json!("TW"),
        "an unknown country keeps the old one"
    );
    log_in(&t, TOLD, "1", "new@example.com", &[]);
    assert_eq!(run(&t, &m).sent, 1);
    assert_eq!(m.person("new@example.com").unwrap()["unsubscribed"], json!(true));
    assert_eq!(m.person("a+b@example.com"), None);
}

#[test]
fn a_service_that_is_down_loses_nobody_and_a_refusal_blocks_nobody() {
    let t = contact_relay(true, vec![]);
    let m = FakeMail::default();
    log_in(&t, TOLD, "1", "a@example.com", &[]);
    log_in(&t, TOLD, "2", "b@example.com", &[]);
    for status in [401, 429, 500] {
        *m.down.lock().unwrap() = Some(status);
        let r = run(&t, &m);
        assert_eq!((r.sent, r.refused), (0, 0));
        let why = r.problem.unwrap();
        assert!(
            why.contains(&status.to_string()) && !why.contains("example.com"),
            "{why}"
        );
    }
    *m.down.lock().unwrap() = Some(422);
    assert_eq!(run(&t, &m).refused, 2);
    *m.down.lock().unwrap() = None;
    assert_eq!(run(&t, &m).sent, 0, "refused ones wait for their next login");
    log_in(&t, TOLD, "1", "a@example.com", &[]);
    assert_eq!(run(&t, &m).sent, 1);
}

#[test]
fn a_hole_in_the_log_is_waited_for_and_then_passed() {
    let t = contact_relay(true, vec![]);
    let m = FakeMail::default();
    // a login that failed between the count and the entry
    block_on(t.relay.storage().add("contact-log:count", 1)).unwrap();
    log_in(&t, TOLD, "1", "a@example.com", &[]);
    assert_eq!(run(&t, &m).sent, 0);
    t.advance(60_000);
    assert_eq!(run(&t, &m).sent, 0);
    t.advance(600_000);
    assert_eq!(run(&t, &m).sent, 1);
}

#[test]
fn a_forgotten_contact_is_deleted_everywhere_and_stays_away() {
    let id = contact_id("google:1");
    let t = contact_relay(true, vec![]);
    let m = FakeMail::default();
    log_in(&t, TOLD, "1", "a@example.com", &[]);
    run(&t, &m);
    let ids = [id.clone()];
    let store = t.relay.storage();
    // not while the service cannot be asked
    assert!(block_on(forget(store, None, &ids)).unwrap().problem.is_some());
    *m.down.lock().unwrap() = Some(500);
    assert!(
        block_on(forget(store, Some(&m as &dyn JsonApi), &ids))
            .unwrap()
            .problem
            .is_some()
    );
    assert!(kept(&t, "1").is_some());
    *m.down.lock().unwrap() = None;
    assert_eq!(
        block_on(forget(store, Some(&m as &dyn JsonApi), &ids))
            .unwrap()
            .sent,
        1
    );
    assert_eq!((kept(&t, "1"), m.person("a@example.com")), (None, None));
    assert_eq!(run(&t, &m).sent, 0);

    let listed = contact_relay(true, vec![id]);
    log_in(&listed, TOLD, "1", "a@example.com", &[]);
    assert_eq!(kept(&listed, "1"), None);
}

#[test]
fn languages_and_countries() {
    assert_eq!(language_of(Some("zh-Hant-TW,en")), "zh-TW");
    assert_eq!(language_of(Some("en-US,zh-TW")), "en");
    assert_eq!(language_of(None), "en");
    assert_eq!(country_of(Some("TW")), "TW");
    for bad in [None, Some("XX"), Some("T1"), Some("tw"), Some("Taiwan")] {
        assert_eq!(country_of(bad), "");
    }
    assert!(gets_news("TW") && gets_news("US"));
    assert!(!gets_news("DE") && !gets_news("GB") && !gets_news(""));
}

/// The plan of the shared relay over HTTP: reports, places and who gets into a room.
mod plan {
    use super::*;
    use crate::Access;
    use crate::plan::{PlanConfig, TRIAL_MS, plan_id};
    use smurg_proto::relay::{BYE_SHARING_STOPPED, Bytes32, member_hash};

    /// What is paid for, and the mails about it.
    mod pay;

    const DAY: u64 = 24 * 3600 * 1000;

    impl T {
        fn with_plan(starts_at: u64, free: &[&str]) -> T {
            let clock = Arc::new(AtomicU64::new(T0));
            let mut config = RelayConfig::new(ISSUER, SigningKey::from_bytes(&[7; 32]));
            config.dev_login = true;
            config.web_origins = vec!["https://web.test".into()];
            let mut plan = PlanConfig::new(starts_at);
            plan.free = free.iter().map(|f| plan_id(&user(f))).collect();
            config.plan = Some(plan);
            let c2 = clock.clone();
            let storage = MemoryStorage::new(move || c2.load(Ordering::SeqCst));
            let oidc = FakeOidc::default();
            let relay = Relay::new(
                config,
                storage,
                oidc.clone(),
                Box::new(FakeClock(clock.clone())),
                Box::new(Counter(AtomicU64::new(1))),
            );
            T { relay, clock, oidc }
        }
        fn claim_one(&self, token: &str, ws: WorkspaceId) {
            let r = self.send(bearer(
                Request::new("POST", "/api/workspaces").json(&json!({ "workspace_id": ws })),
                token,
            ));
            assert_eq!(r.status, 200, "{}", r.text());
        }
        fn report(&self, token: &str, ws: WorkspaceId, version: u64, who: &[&str]) -> Response {
            let members: Vec<String> = who.iter().map(|w| member_hash(&ws, &user(w))).collect();
            self.send(bearer(
                Request::new("POST", "/api/workspaces/members")
                    .json(&json!({ "workspace_id": ws, "version": version, "members": members })),
                token,
            ))
        }
        fn end(&self, token: &str, ws: WorkspaceId, version: u64) -> Response {
            self.send(bearer(
                Request::new("POST", "/api/workspaces/members")
                    .json(&json!({ "workspace_id": ws, "version": version, "members": [], "ended": true })),
                token,
            ))
        }
        fn place(&self, token: &str, ws: WorkspaceId) -> Value {
            let r = self.send(bearer(
                Request::new("POST", "/api/workspaces/place").json(&json!({ "workspace_id": ws })),
                token,
            ));
            assert_eq!(r.status, 200, "{}", r.text());
            T::json(&r)
        }
        fn plan(&self, token: &str) -> Value {
            let r = self.send(bearer(Request::new("GET", "/api/plan"), token));
            assert_eq!(r.status, 200, "{}", r.text());
            T::json(&r)
        }
        /// What the account may do in the room, or the status it is refused with.
        fn enter(&self, token: &str, ws: WorkspaceId) -> Result<Access, (u16, String)> {
            let key = Bytes32(x25519_public_key(&[5; 32])).to_base64url();
            let r = Request::new("GET", &format!("/ws/{ws}?key={key}"));
            block_on(self.relay.admit(&bearer(r, token)))
                .map(|a| a.access)
                .map_err(|r| (r.status, r.text()))
        }
    }

    fn user(s: &str) -> UserId {
        UserId::new(s).unwrap()
    }
    fn w(n: u8) -> WorkspaceId {
        WorkspaceId::from_random_bytes([n; 16])
    }
    const BOB: &str = "dev:bob@example.com";
    const EVE: &str = "dev:eve@example.com";
    fn member(a: &Result<Access, (u16, String)>) -> bool {
        matches!(a, Ok(Access::Member { .. }))
    }

    #[test]
    fn no_plan_changes_nothing() {
        let t = T::new(true, false);
        let (ann, bob) = (t.dev_token("ann@example.com"), t.dev_token("bob@example.com"));
        t.claim_one(&ann, w(1));
        assert_eq!(t.enter(&bob, w(1)), Ok(Access::default()));
        assert_eq!(t.plan(&ann)["state"], "none");
        assert_eq!(t.place(&ann, w(1))["granted"], true);
        let keys = t.relay.storage().keys();
        let r = t.report(&ann, w(1), 1, &[BOB]);
        assert_eq!((r.status, r.rooms.len()), (200, 0));
        // it keeps no list
        let new: Vec<_> = t
            .relay
            .storage()
            .keys()
            .into_iter()
            .filter(|k| !keys.contains(k))
            .collect();
        assert!(new.is_empty(), "{new:?}");
    }

    #[test]
    fn before_the_start_all_may_and_the_trial_starts_with_it() {
        let t = T::with_plan(T0 + 10 * DAY, &[]);
        let (ann, bob, eve) = (
            t.dev_token("ann@example.com"),
            t.dev_token("bob@example.com"),
            t.dev_token("eve@example.com"),
        );
        for n in 1..=5 {
            t.claim_one(&ann, w(n));
            if n < 5 {
                assert_eq!(t.report(&ann, w(n), 1, &[BOB]).status, 200);
            }
        }
        assert_eq!(t.plan(&ann)["state"], "later");
        // nobody is shut out yet, the owner of an old smurg neither
        assert!(member(&t.enter(&bob, w(5))));
        assert!(member(&t.enter(&eve, w(1))));
        assert_eq!(t.place(&ann, w(5))["granted"], true);
        t.advance(10 * DAY);
        let (ann, bob, eve) = (
            t.dev_token("ann@example.com"),
            t.dev_token("bob@example.com"),
            t.dev_token("eve@example.com"),
        );
        let p = t.plan(&ann);
        assert_eq!((&p["state"], &p["places"]), (&json!("trial"), &json!(3)));
        assert_eq!(p["until"], T0 + 10 * DAY + TRIAL_MS);
        // the four from before go on, a fifth does not come
        assert!((1..=4).all(|n| member(&t.enter(&bob, w(n)))));
        assert!(matches!(t.enter(&eve, w(1)), Ok(Access::Joining { .. })));
        assert_eq!(t.place(&ann, w(5))["reason"], "trial_full");
        // its owner said nothing about it: nobody else gets in
        assert_eq!(t.enter(&bob, w(5)).unwrap_err().0, 403);
        assert_eq!(t.report(&ann, w(5), 1, &[]).status, 200);
        assert!(matches!(t.enter(&bob, w(5)), Ok(Access::Joining { .. })));
        t.advance(TRIAL_MS);
        let (ann, bob) = (t.dev_token("ann@example.com"), t.dev_token("bob@example.com"));
        assert_eq!(t.plan(&ann)["state"], "over");
        let (status, text) = t.enter(&bob, w(1)).unwrap_err();
        assert_eq!(status, 403);
        assert!(text.contains("not shared now"), "{text}");
        // the owner alone always may
        assert_eq!(t.enter(&ann, w(1)), Ok(Access::default()));
        assert_eq!(t.place(&ann, w(5))["reason"], "trial_over");
    }

    #[test]
    fn an_owner_who_updates_late_gets_the_whole_trial() {
        let t = T::with_plan(T0 + DAY, &[]);
        let ann = t.dev_token("ann@example.com");
        for n in 1..=4 {
            t.claim_one(&ann, w(n));
        }
        t.advance(6 * DAY);
        let at = T0 + 6 * DAY;
        for n in 1..=4 {
            assert_eq!(
                T::json(&t.report(&ann, w(n), 1, &[BOB]))["sharing"],
                true,
                "workspace {n}"
            );
        }
        assert_eq!(t.plan(&ann)["until"], at + TRIAL_MS);
    }

    #[test]
    fn places_and_what_gives_them_back() {
        let t = T::with_plan(T0, &[]);
        let (ann, bob) = (t.dev_token("ann@example.com"), t.dev_token("bob@example.com"));
        assert_eq!(t.plan(&ann)["state"], "new");
        for n in 1..=4 {
            t.claim_one(&ann, w(n));
            t.report(&ann, w(n), 1, &[]);
        }
        // asking alone starts no trial
        assert_eq!(t.place(&ann, w(1))["granted"], true);
        assert_eq!(t.plan(&ann)["state"], "new");
        for n in 1..=3 {
            t.advance(1000);
            assert_eq!(t.place(&ann, w(n))["granted"], true);
            let r = t.report(&ann, w(n), 2, &[BOB]);
            assert_eq!(r.rooms, vec![w(n)]);
        }
        assert_eq!(t.place(&ann, w(4))["reason"], "trial_full");
        // the same word again asks its own room again, an older one is refused
        assert_eq!(t.report(&ann, w(1), 2, &[BOB]).rooms, vec![w(1)]);
        assert_eq!(t.report(&ann, w(1), 1, &[]).status, 409);
        assert!(member(&t.enter(&bob, w(1))));
        // only the owner is left: the place is free at once
        assert_eq!(t.report(&ann, w(2), 3, &[]).rooms, vec![w(2)]);
        assert_eq!(t.place(&ann, w(4))["granted"], true);
        t.report(&ann, w(4), 2, &[BOB]);
        // deleted: free as well
        assert_eq!(t.end(&ann, w(3), 9).status, 200);
        assert!(matches!(t.enter(&bob, w(3)), Ok(Access::Joining { .. })));
        assert_eq!(t.place(&ann, w(2))["granted"], true);
        // a removed member is no member
        assert_eq!(t.report(&ann, w(1), 5, &[EVE]).status, 200);
        assert!(matches!(t.enter(&bob, w(1)), Ok(Access::Joining { .. })));
        // and nobody else speaks for the workspace
        assert_eq!(t.report(&bob, w(1), 9, &[BOB]).status, 403);
        assert_eq!(t.report(&ann, w(9), 1, &[]).status, 404);
        let r = t.send(bearer(
            Request::new("POST", "/api/workspaces/members")
                .json(&json!({ "workspace_id": w(1), "version": 9, "members": ["bob@example.com"] })),
            &ann,
        ));
        assert_eq!(r.status, 400);
    }

    #[test]
    fn a_free_account_has_no_limit() {
        let t = T::with_plan(T0, &["dev:ann@example.com"]);
        let (ann, bob) = (t.dev_token("ann@example.com"), t.dev_token("bob@example.com"));
        for n in 1..=9 {
            t.claim_one(&ann, w(n));
            assert_eq!(t.place(&ann, w(n))["granted"], true);
            assert_eq!(T::json(&t.report(&ann, w(n), 1, &[BOB]))["sharing"], true);
        }
        let p = t.plan(&ann);
        assert_eq!((&p["state"], p.get("places")), (&json!("free"), None));
        t.advance(20 * DAY);
        let bob2 = t.dev_token("bob@example.com");
        assert!(member(&t.enter(&bob2, w(9))));
        let _ = bob;
    }

    #[test]
    fn a_page_learns_in_the_room_why_it_is_not_let_in() {
        let t = T::with_plan(T0, &[]);
        let ann = t.dev_token("ann@example.com");
        t.claim_one(&ann, w(1));
        let key = Bytes32(x25519_public_key(&[5; 32])).to_base64url();
        let r = Request::new("GET", &format!("/ws/{}?key={key}", w(1)))
            .header("origin", "https://web.test")
            .header("cookie", &cookie(&t.dev_token("bob@example.com")));
        let a = block_on(t.relay.admit(&r)).unwrap();
        assert!(matches!(
            a.access,
            Access::Refused {
                code: BYE_SHARING_STOPPED,
                ..
            }
        ));
    }

    #[test]
    fn a_deleted_workspace_gives_its_claim_back_once() {
        let t = T::new(true, false);
        let ann = t.dev_token("ann@example.com");
        for n in 1..=50 {
            t.claim_one(&ann, w(n));
        }
        let claim = |n: u8| {
            t.send(bearer(
                Request::new("POST", "/api/workspaces").json(&json!({ "workspace_id": w(n) })),
                &ann,
            ))
            .status
        };
        assert_eq!(claim(51), 403);
        assert_eq!(t.end(&ann, w(1), 2).status, 200);
        assert_eq!(t.end(&ann, w(1), 2).status, 200);
        assert_eq!((claim(51), claim(52)), (200, 403));
        // a request that failed before the count was right is made good by the next one
        let key = crate::router::claim_key(&w(2));
        let half = json!({ "owner_user": user("dev:ann@example.com"), "created_at": T0, "ended_at": T0, "counted": true });
        block_on(t.relay.storage().put(&key, half.to_string(), None)).unwrap();
        assert_eq!(t.end(&ann, w(2), 2).status, 200);
        assert_eq!(t.end(&ann, w(2), 2).status, 200);
        assert_eq!((claim(52), claim(53)), (200, 403));
        // nobody else can take the id
        let bob = t.dev_token("bob@example.com");
        let r = t.send(bearer(
            Request::new("POST", "/api/workspaces").json(&json!({ "workspace_id": w(1) })),
            &bob,
        ));
        assert_eq!(r.status, 409);
    }
}
