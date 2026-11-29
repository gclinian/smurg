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
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::relay::{IdentityClaims, Jwks, identity_audience, jwt_verify_jwks};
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
    assert!(r.text().contains("The code your terminal shows"));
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
    assert!(r.text().contains("Open this link in the smurg app"));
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
    let m = MachineId::from_bytes([4; 16]);
    let path = format!("/ws/{}?machine={m}", ws());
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
            bearer(Request::new("GET", &format!("/ws/{}?machine=zz", ws())), &tok)
        )
        .unwrap_err()
        .status,
        400
    );
    assert_eq!(
        admit(&t, bearer(Request::new("GET", "/ws/nope?machine=00"), &tok))
            .unwrap_err()
            .status,
        404
    );
    // the route itself through handle(): 426 when admitted
    assert_eq!(t.send(bearer(Request::new("GET", &path), &tok)).status, 426);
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
