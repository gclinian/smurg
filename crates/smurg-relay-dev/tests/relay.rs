//! The dev relay with real WebSocket clients.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use smurg_proto::ids::{MachineId, UserId, WorkspaceId};
use smurg_proto::relay::{
    BYE_ACCOUNT_FULL, BYE_BAD_FRAME, BYE_NOT_A_MEMBER, BYE_REPLACED, BYE_UNAUTHORIZED, Bytes32,
    IdentityClaims, Jwks, MAX_FRAME_BYTES, MAX_MACHINES_PER_ACCOUNT, MachineMsg, RelayMsg, admission_mac,
    decode_frame, encode_frame, identity_audience, jwt_verify_jwks, own_audience, own_ws_path, ws_path,
    x25519_public_key,
};
use smurg_relay_dev::{DevRelayConfig, RelayHandle, spawn};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn http(
    relay: &RelayHandle,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let mut s = TcpStream::connect(relay.addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let auth = token
        .map(|t| format!("authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\ncontent-type: application/json\r\n{auth}content-length: {}\r\n\r\n{body}",
        relay.addr,
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let status: u16 = text.split(' ').nth(1).unwrap().parse().unwrap();
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn login(relay: &RelayHandle, email: &str) -> String {
    let (st, v) = http(
        relay,
        "POST",
        "/api/dev/login",
        None,
        Some(json!({"name": email, "email": email})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    v["session_token"].as_str().unwrap().to_string()
}

fn ws_id() -> WorkspaceId {
    WorkspaceId::from_random_bytes([5; 16])
}

/// The private key of test machine `b`.
fn secret(b: u8) -> [u8; 32] {
    [b; 32]
}

/// The public key of test machine `b`.
fn key(b: u8) -> [u8; 32] {
    x25519_public_key(&secret(b))
}

/// The machine id of test machine `b` (derived from its key, as the relay does).
fn m(b: u8) -> MachineId {
    MachineId::from_noise_key(&key(b))
}

async fn claim(relay: &RelayHandle, token: &str) {
    let (st, v) = http(
        relay,
        "POST",
        "/api/workspaces",
        Some(token),
        Some(json!({"workspace_id": ws_id()})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
}

/// Opens a room socket with machine `b`'s public key and reads the challenge (relay key, nonce).
async fn open(relay: &RelayHandle, token: &str, b: u8) -> (Ws, [u8; 32], [u8; 32]) {
    let url = format!("{}{}", relay.ws_url(), ws_path(&ws_id(), &key(b), Some(token)));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    match next_ctl(&mut ws).await {
        RelayMsg::Challenge { relay_key, nonce } => (ws, relay_key.0, nonce.0),
        other => panic!("expected the challenge, got {other:?}"),
    }
}

/// The `prove` answer of a machine holding `secret` for the key `key`.
fn prove_msg(secret: &[u8; 32], key: &[u8; 32], relay_key: &[u8; 32], nonce: &[u8; 32]) -> Message {
    let mac = admission_mac(secret, relay_key, &ws_id(), nonce, key, relay_key).unwrap();
    Message::Text(MachineMsg::Prove { mac: Bytes32(mac) }.to_json().unwrap().into())
}

/// Opens a room socket as machine `b` and proves its key.
async fn connect(relay: &RelayHandle, token: &str, b: u8) -> Ws {
    let (mut ws, rk, n) = open(relay, token, b).await;
    ws.send(prove_msg(&secret(b), &key(b), &rk, &n)).await.unwrap();
    ws
}

/// Nothing arrives within `ms`.
async fn silent(ws: &mut Ws, ms: u64) {
    if let Ok(m) = timeout(Duration::from_millis(ms), ws.next()).await {
        panic!("expected silence, got {m:?}");
    }
}

async fn next(ws: &mut Ws) -> Message {
    timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out")
        .expect("closed")
        .expect("error")
}

async fn next_ctl(ws: &mut Ws) -> RelayMsg {
    loop {
        match next(ws).await {
            Message::Text(t) => return RelayMsg::from_json(t.as_str()).unwrap(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("expected a control message, got {other:?}"),
        }
    }
}

async fn expect_bye(ws: &mut Ws, code: u16) {
    match next_ctl(ws).await {
        RelayMsg::Bye { code: c, .. } => assert_eq!(c, code),
        other => panic!("expected bye {code}, got {other:?}"),
    }
    match next(ws).await {
        Message::Close(Some(f)) => assert_eq!(u16::from(f.code), code),
        other => panic!("expected close {code}, got {other:?}"),
    }
}

#[tokio::test]
async fn two_machines_presence_frames_unreachable() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let bob = login(&relay, "bob@example.com").await;
    claim(&relay, &ann).await;

    let mut a = connect(&relay, &ann, 1).await;
    match next_ctl(&mut a).await {
        RelayMsg::Hello {
            you,
            owner_user,
            peers,
            report_members: false,
        } => {
            assert_eq!(you, m(1));
            assert_eq!(owner_user.as_str(), "dev:ann@example.com");
            assert!(peers.is_empty());
        }
        other => panic!("{other:?}"),
    }
    // bob connects with the bearer in Authorization (no ?token=)
    let mut req = format!("{}{}", relay.ws_url(), ws_path(&ws_id(), &key(2), None))
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {bob}").parse().unwrap());
    let (mut b, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let RelayMsg::Challenge { relay_key, nonce } = next_ctl(&mut b).await else {
        panic!("no challenge")
    };
    b.send(prove_msg(&secret(2), &key(2), &relay_key.0, &nonce.0))
        .await
        .unwrap();
    match next_ctl(&mut b).await {
        RelayMsg::Hello { peers, .. } => {
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0].machine, m(1));
            assert!(peers[0].owner);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        next_ctl(&mut a).await,
        RelayMsg::PeerOnline {
            machine: m(2),
            user: "dev:bob@example.com".parse().unwrap(),
            owner: false
        }
    );

    // a -> b, the id rewritten to the source
    a.send(Message::Binary(encode_frame(&m(2), b"hello bob").unwrap().into()))
        .await
        .unwrap();
    match next(&mut b).await {
        Message::Binary(f) => {
            let (src, payload) = decode_frame(&f).unwrap();
            assert_eq!((src, payload), (m(1), &b"hello bob"[..]));
        }
        other => panic!("{other:?}"),
    }
    b.send(Message::Binary(encode_frame(&m(1), b"hi ann").unwrap().into()))
        .await
        .unwrap();
    match next(&mut a).await {
        Message::Binary(f) => assert_eq!(decode_frame(&f).unwrap(), (m(2), &b"hi ann"[..])),
        other => panic!("{other:?}"),
    }
    // unreachable
    a.send(Message::Binary(encode_frame(&m(9), b"x").unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ctl(&mut a).await, RelayMsg::Unreachable { machine: m(9) });
    // ping
    a.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    assert_eq!(next_ctl(&mut a).await, RelayMsg::Pong);
    // offline
    b.close(None).await.unwrap();
    assert_eq!(next_ctl(&mut a).await, RelayMsg::PeerOffline { machine: m(2) });
    relay.shutdown().await;
}

#[tokio::test]
async fn a_proven_key_replaces_the_old_socket() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let eve = login(&relay, "eve@example.com").await;
    claim(&relay, &ann).await;
    let mut a1 = connect(&relay, &ann, 1).await;
    next_ctl(&mut a1).await;
    let mut watcher = connect(&relay, &eve, 3).await;
    next_ctl(&mut watcher).await;
    next_ctl(&mut a1).await; // peer.online m3

    // ann again with the same key: the first socket is replaced
    let mut a2 = connect(&relay, &ann, 1).await;
    expect_bye(&mut a1, BYE_REPLACED).await;
    match next_ctl(&mut a2).await {
        RelayMsg::Hello { peers, .. } => assert_eq!(peers.len(), 1),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        next_ctl(&mut watcher).await,
        RelayMsg::PeerOffline { machine: m(1) }
    );
    assert!(matches!(
        next_ctl(&mut watcher).await,
        RelayMsg::PeerOnline { owner: true, .. }
    ));
    // frames go to the new socket
    watcher
        .send(Message::Binary(encode_frame(&m(1), b"to a2").unwrap().into()))
        .await
        .unwrap();
    match next(&mut a2).await {
        Message::Binary(f) => assert_eq!(decode_frame(&f).unwrap().1, b"to a2"),
        other => panic!("{other:?}"),
    }
    // the key holder under another account also replaces it (only the key holder gets this far)
    let mut a3 = connect(&relay, &eve, 1).await;
    expect_bye(&mut a2, BYE_REPLACED).await;
    assert!(matches!(next_ctl(&mut a3).await, RelayMsg::Hello { .. }));
    relay.shutdown().await;
}

#[tokio::test]
async fn caps_and_bad_frames() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    claim(&relay, &ann).await;
    let mut socks = Vec::new();
    for i in 0..MAX_MACHINES_PER_ACCOUNT as u8 {
        let mut s = connect(&relay, &ann, 10 + i).await;
        next_ctl(&mut s).await;
        socks.push(s);
    }
    let mut extra = connect(&relay, &ann, 99).await;
    expect_bye(&mut extra, BYE_ACCOUNT_FULL).await;

    // a frame larger than 1 MiB closes the sender with 4005
    let bob = login(&relay, "bob@example.com").await;
    let mut b = connect(&relay, &bob, 50).await;
    next_ctl(&mut b).await;
    let mut big = encode_frame(&m(10), &[]).unwrap();
    big.resize(MAX_FRAME_BYTES + 1, 7);
    b.send(Message::Binary(big.into())).await.unwrap();
    expect_bye(&mut b, BYE_BAD_FRAME).await;
    // exactly 1 MiB passes
    let mut c = connect(&relay, &bob, 51).await;
    next_ctl(&mut c).await;
    let mut ok = encode_frame(&m(10), &[]).unwrap();
    ok.resize(MAX_FRAME_BYTES, 7);
    c.send(Message::Binary(ok.into())).await.unwrap();
    let first = &mut socks[0];
    loop {
        match next(first).await {
            Message::Binary(f) => {
                assert_eq!(f.len(), MAX_FRAME_BYTES);
                assert_eq!(decode_frame(&f).unwrap().0, m(51));
                break;
            }
            Message::Text(_) => continue, // presence of bob's sockets
            other => panic!("{other:?}"),
        }
    }
    // an unknown control message closes with 4005
    c.send(Message::Text(r#"{"t":"what"}"#.into())).await.unwrap();
    expect_bye(&mut c, BYE_BAD_FRAME).await;
    relay.shutdown().await;
}

#[tokio::test]
async fn upgrade_refusals() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let url = format!("{}{}", relay.ws_url(), ws_path(&ws_id(), &key(1), Some(&ann)));
    // not claimed: 404
    match tokio_tungstenite::connect_async(url.clone()).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 404),
        other => panic!("{other:?}"),
    }
    claim(&relay, &ann).await;
    // a bad token: 401
    let bad = format!("{}{}", relay.ws_url(), ws_path(&ws_id(), &key(1), Some("x.y.z")));
    match tokio_tungstenite::connect_async(bad).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 401),
        other => panic!("{other:?}"),
    }
    // the old form (?machine=) is refused with a clear message
    let old = format!("{}/ws/{}?machine={}&token={ann}", relay.ws_url(), ws_id(), m(1));
    match tokio_tungstenite::connect_async(old).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
            assert_eq!(r.status().as_u16(), 400);
            let body = String::from_utf8_lossy(r.body().as_deref().unwrap_or_default()).to_string();
            assert!(body.contains("too old"), "{body}");
        }
        other => panic!("{other:?}"),
    }
    assert!(tokio_tungstenite::connect_async(url).await.is_ok());
    relay.shutdown().await;
}

#[tokio::test]
async fn dev_login_claim_identity_jwks() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let bob = login(&relay, "bob@example.com").await;
    claim(&relay, &ann).await;
    let (st, v) = http(
        &relay,
        "POST",
        "/api/workspaces",
        Some(&bob),
        Some(json!({"workspace_id": ws_id()})),
    )
    .await;
    assert_eq!((st, v["error"].as_str()), (409, Some("conflict")));
    let (st, v) = http(
        &relay,
        "POST",
        "/api/identity",
        Some(&bob),
        Some(json!({"workspace_id": ws_id(), "machine_id": m(4)})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let token = v["identity_token"].as_str().unwrap();
    let (st, jwks) = http(&relay, "GET", "/.well-known/jwks.json", None, None).await;
    assert_eq!(st, 200);
    let jwks: Jwks = serde_json::from_value(jwks).unwrap();
    assert_eq!(jwks, relay.jwks);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let c: IdentityClaims = jwt_verify_jwks(token, &jwks, &identity_audience(&ws_id()), now).unwrap();
    assert_eq!(c.sub.as_str(), "dev:bob@example.com");
    assert_eq!(c.mk, m(4));
    assert_eq!(c.iss, relay.url);
    // device start works over the real server too
    let (st, v) = http(&relay, "POST", "/api/device/start", None, None).await;
    assert_eq!(st, 200, "{v}");
    assert!(
        v["verification_uri"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{}/device?code=", relay.url))
    );
    relay.shutdown().await;
}

#[tokio::test]
async fn shutdown_says_going_away() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    claim(&relay, &ann).await;
    let mut a = connect(&relay, &ann, 1).await;
    next_ctl(&mut a).await;
    relay.shutdown().await;
    expect_bye(&mut a, smurg_proto::relay::BYE_GOING_AWAY).await;
}

#[tokio::test]
async fn wrong_late_and_early_frames_are_refused() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let mal = login(&relay, "mallory@example.com").await;
    claim(&relay, &ann).await;
    let mut a = connect(&relay, &ann, 1).await;
    next_ctl(&mut a).await; // hello

    // a wrong MAC: bye 4006, and the member hears nothing about it
    let (mut w, rk, n) = open(&relay, &mal, 2).await;
    let mut bad = n;
    bad[0] ^= 1;
    w.send(prove_msg(&secret(2), &key(2), &rk, &bad)).await.unwrap();
    expect_bye(&mut w, BYE_UNAUTHORIZED).await;

    // a proof replayed from another socket's challenge
    let (mut s1, rk1, n1) = open(&relay, &mal, 2).await;
    let (mut s2, _rk2, _n2) = open(&relay, &mal, 2).await;
    s2.send(prove_msg(&secret(2), &key(2), &rk1, &n1)).await.unwrap();
    expect_bye(&mut s2, BYE_UNAUTHORIZED).await;
    let _ = s1.close(None).await;

    // frames before the proof are dropped: nothing comes back, nothing reaches the member
    let (mut e, rk, n) = open(&relay, &mal, 3).await;
    e.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    e.send(Message::Binary(encode_frame(&m(1), b"sneak").unwrap().into()))
        .await
        .unwrap();
    silent(&mut e, 300).await;
    // then a correct proof still gets in
    e.send(prove_msg(&secret(3), &key(3), &rk, &n)).await.unwrap();
    assert!(matches!(next_ctl(&mut e).await, RelayMsg::Hello { .. }));
    assert!(matches!(next_ctl(&mut a).await, RelayMsg::PeerOnline { .. }));
    silent(&mut a, 200).await; // the early binary frame never arrived

    // no answer in time: bye 4006 after the timeout (10 s)
    let (mut slow, _, _) = open(&relay, &mal, 4).await;
    let started = std::time::Instant::now();
    match timeout(Duration::from_secs(15), slow.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => assert!(matches!(
            RelayMsg::from_json(t.as_str()).unwrap(),
            RelayMsg::Bye {
                code: BYE_UNAUTHORIZED,
                ..
            }
        )),
        other => panic!("{other:?}"),
    }
    assert!(started.elapsed() >= Duration::from_secs(9));
    relay.shutdown().await;
}

/// The security review's F4: an outsider account cannot take a member's machine id, sees no presence
/// before proving, and cannot keep the member's machine out of the room.
#[tokio::test]
async fn f4_outsider_cannot_squat_a_member_id() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let bob = login(&relay, "bob@example.com").await;
    let mal = login(&relay, "mallory@example.com").await;
    claim(&relay, &ann).await;
    let mut a = connect(&relay, &ann, 1).await;
    next_ctl(&mut a).await;

    // the outsider opens a socket: the challenge is all it gets (no hello, no presence)
    let (mut spy, _, _) = open(&relay, &mal, 66).await;
    silent(&mut spy, 300).await;

    // Bob (machine 2) is offline; Mallory knows his public key and claims it, but cannot prove it
    // with a key of her own: refused
    let (mut squat, rk, n) = open(&relay, &mal, 2).await;
    squat
        .send(prove_msg(&secret(66), &key(2), &rk, &n))
        .await
        .unwrap();
    expect_bye(&mut squat, BYE_UNAUTHORIZED).await;
    // a socket that holds Bob's key without proving does not block him either
    let (mut holder, _, _) = open(&relay, &mal, 2).await;
    let mut b = connect(&relay, &bob, 2).await;
    match next_ctl(&mut b).await {
        RelayMsg::Hello { you, peers, .. } => {
            assert_eq!(you, m(2));
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0].machine, m(1));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        next_ctl(&mut a).await,
        RelayMsg::PeerOnline {
            machine: m(2),
            user: "dev:bob@example.com".parse().unwrap(),
            owner: false
        }
    );
    // the waiting sockets heard nothing of it and are closed when their time is up
    silent(&mut spy, 200).await;
    match timeout(Duration::from_secs(15), holder.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => assert!(matches!(
            RelayMsg::from_json(t.as_str()).unwrap(),
            RelayMsg::Bye {
                code: BYE_UNAUTHORIZED,
                ..
            }
        )),
        other => panic!("{other:?}"),
    }
    // Mallory proving her own key gets a slot, but never Bob's id
    let mut own = connect(&relay, &mal, 67).await;
    match next_ctl(&mut own).await {
        RelayMsg::Hello { you, .. } => assert_eq!(you, m(67)),
        other => panic!("{other:?}"),
    }
    relay.shutdown().await;
}

#[tokio::test]
async fn failed_proofs_lock_out_only_that_account() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let mal = login(&relay, "mallory@example.com").await;
    claim(&relay, &ann).await;
    for _ in 0..smurg_relay_core::router::account_limits::FAILED_PROOFS_PER_ACCOUNT_WORKSPACE {
        let (mut w, rk, n) = open(&relay, &mal, 1).await;
        w.send(prove_msg(&secret(9), &key(1), &rk, &n)).await.unwrap();
        expect_bye(&mut w, BYE_UNAUTHORIZED).await;
    }
    let url = format!("{}{}", relay.ws_url(), ws_path(&ws_id(), &key(9), Some(&mal)));
    match tokio_tungstenite::connect_async(url).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 429),
        other => panic!("{other:?}"),
    }
    // the member whose id was tried is not affected
    let mut a = connect(&relay, &ann, 1).await;
    assert!(matches!(next_ctl(&mut a).await, RelayMsg::Hello { .. }));
    relay.shutdown().await;
}

// -------------------------------------------------------------------------------------------------
// The rooms of one account's own computers (`/ws/own`)

fn user(email: &str) -> UserId {
    format!("dev:{email}").parse().unwrap()
}

/// The room id of `email`'s own computers, as the machines compute it for the proof.
fn own_id(email: &str) -> WorkspaceId {
    WorkspaceId::own_room(&user(email))
}

/// Opens a socket at `url` and reads the challenge.
async fn open_url(url: String) -> (Ws, [u8; 32], [u8; 32]) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    match next_ctl(&mut ws).await {
        RelayMsg::Challenge { relay_key, nonce } => (ws, relay_key.0, nonce.0),
        other => panic!("expected the challenge, got {other:?}"),
    }
}

/// The `prove` answer of machine `b` for the room `room`.
fn prove_in(room: &WorkspaceId, b: u8, relay_key: &[u8; 32], nonce: &[u8; 32]) -> Message {
    let mac = admission_mac(&secret(b), relay_key, room, nonce, &key(b), relay_key).unwrap();
    Message::Text(MachineMsg::Prove { mac: Bytes32(mac) }.to_json().unwrap().into())
}

/// Machine `b` of `email` (logged in as `token`) in its account's own room, proven.
async fn connect_own(relay: &RelayHandle, token: &str, email: &str, b: u8) -> Ws {
    let (mut ws, rk, n) = open_url(format!("{}{}", relay.ws_url(), own_ws_path(&key(b), Some(token)))).await;
    ws.send(prove_in(&own_id(email), b, &rk, &n)).await.unwrap();
    ws
}

/// Machine `b` in the room of workspace `id`, proven.
async fn connect_ws(relay: &RelayHandle, token: &str, id: &WorkspaceId, b: u8) -> Ws {
    let (mut ws, rk, n) = open_url(format!("{}{}", relay.ws_url(), ws_path(id, &key(b), Some(token)))).await;
    ws.send(prove_in(id, b, &rk, &n)).await.unwrap();
    ws
}

async fn hello(ws: &mut Ws) -> (MachineId, UserId, Vec<MachineId>) {
    match next_ctl(ws).await {
        RelayMsg::Hello {
            you,
            owner_user,
            peers,
            report_members: false,
        } => (you, owner_user, peers.into_iter().map(|p| p.machine).collect()),
        other => panic!("expected hello, got {other:?}"),
    }
}

#[tokio::test]
async fn own_room_holds_the_machines_of_one_account() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let bob = login(&relay, "bob@example.com").await;

    // no claim: ann's first machine is alone in her own room
    let mut a1 = connect_own(&relay, &ann, "ann@example.com", 1).await;
    assert_eq!(hello(&mut a1).await, (m(1), user("ann@example.com"), vec![]));
    // her second one, with the bearer in Authorization (no ?token=)
    let mut req = format!("{}{}", relay.ws_url(), own_ws_path(&key(2), None))
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {ann}").parse().unwrap());
    let (mut a2, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let RelayMsg::Challenge { relay_key, nonce } = next_ctl(&mut a2).await else {
        panic!("no challenge")
    };
    a2.send(prove_in(&own_id("ann@example.com"), 2, &relay_key.0, &nonce.0))
        .await
        .unwrap();
    assert_eq!(hello(&mut a2).await, (m(2), user("ann@example.com"), vec![m(1)]));
    assert_eq!(
        next_ctl(&mut a1).await,
        RelayMsg::PeerOnline {
            machine: m(2),
            user: user("ann@example.com"),
            owner: true
        }
    );
    a1.send(Message::Binary(encode_frame(&m(2), b"hi me").unwrap().into()))
        .await
        .unwrap();
    match next(&mut a2).await {
        Message::Binary(f) => assert_eq!(decode_frame(&f).unwrap(), (m(1), &b"hi me"[..])),
        other => panic!("{other:?}"),
    }

    // bob on /ws/own lands in his own room: he sees neither of ann's machines, they hear nothing
    let mut b = connect_own(&relay, &bob, "bob@example.com", 3).await;
    assert_eq!(hello(&mut b).await, (m(3), user("bob@example.com"), vec![]));
    silent(&mut a1, 200).await;
    silent(&mut a2, 100).await;
    b.send(Message::Binary(encode_frame(&m(1), b"x").unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ctl(&mut b).await, RelayMsg::Unreachable { machine: m(1) });
    a1.send(Message::Binary(encode_frame(&m(3), b"x").unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ctl(&mut a1).await, RelayMsg::Unreachable { machine: m(3) });
    // ping, and the others see a machine go
    a2.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    assert_eq!(next_ctl(&mut a2).await, RelayMsg::Pong);
    b.close(None).await.unwrap();
    silent(&mut a1, 200).await;
    a2.close(None).await.unwrap();
    assert_eq!(next_ctl(&mut a1).await, RelayMsg::PeerOffline { machine: m(2) });
    relay.shutdown().await;
}

/// Anyone can compute an account's own-room id and claim it as a workspace: that workspace's room is
/// another room, and nothing in it reaches the account's own machines.
#[tokio::test]
async fn a_workspace_claimed_under_an_own_room_id_is_another_room() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let mal = login(&relay, "mallory@example.com").await;
    let mut a1 = connect_own(&relay, &ann, "ann@example.com", 1).await;
    hello(&mut a1).await;

    let id = own_id("ann@example.com");
    let (st, v) = http(
        &relay,
        "POST",
        "/api/workspaces",
        Some(&mal),
        Some(json!({"workspace_id": id})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let mut w = connect_ws(&relay, &mal, &id, 5).await;
    assert_eq!(hello(&mut w).await, (m(5), user("mallory@example.com"), vec![]));
    silent(&mut a1, 200).await;
    w.send(Message::Binary(encode_frame(&m(1), b"x").unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ctl(&mut w).await, RelayMsg::Unreachable { machine: m(1) });
    silent(&mut a1, 200).await;

    // ann's machine in that workspace's room meets mallory's there, not her own machine
    let mut a2 = connect_ws(&relay, &ann, &id, 2).await;
    let (you, owner, peers) = hello(&mut a2).await;
    assert_eq!(
        (you, owner, peers),
        (m(2), user("mallory@example.com"), vec![m(5)])
    );
    assert!(matches!(
        next_ctl(&mut w).await,
        RelayMsg::PeerOnline { owner: false, .. }
    ));
    silent(&mut a1, 200).await;
    // and her own room still holds only her own machine
    a1.send(Message::Binary(encode_frame(&m(5), b"x").unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ctl(&mut a1).await, RelayMsg::Unreachable { machine: m(5) });
    let mut a3 = connect_own(&relay, &ann, "ann@example.com", 3).await;
    assert_eq!(hello(&mut a3).await, (m(3), user("ann@example.com"), vec![m(1)]));
    silent(&mut w, 200).await;
    silent(&mut a2, 100).await;
    relay.shutdown().await;
}

#[tokio::test]
async fn own_room_refusals() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let mut a1 = connect_own(&relay, &ann, "ann@example.com", 1).await;
    hello(&mut a1).await;
    let url = || format!("{}{}", relay.ws_url(), own_ws_path(&key(2), Some(&ann)));

    // a wrong MAC
    let (mut w, rk, n) = open_url(url()).await;
    let mut bad = n;
    bad[0] ^= 1;
    w.send(prove_in(&own_id("ann@example.com"), 2, &rk, &bad))
        .await
        .unwrap();
    expect_bye(&mut w, BYE_UNAUTHORIZED).await;
    // a proof over another id (a workspace's, or another account's own room)
    for other in [ws_id(), own_id("bob@example.com")] {
        let (mut w, rk, n) = open_url(url()).await;
        w.send(prove_in(&other, 2, &rk, &n)).await.unwrap();
        expect_bye(&mut w, BYE_UNAUTHORIZED).await;
    }
    // someone else's key
    let (mut w, rk, n) = open_url(url()).await;
    let mac = admission_mac(&secret(9), &rk, &own_id("ann@example.com"), &n, &key(2), &rk).unwrap();
    w.send(Message::Text(
        MachineMsg::Prove { mac: Bytes32(mac) }.to_json().unwrap().into(),
    ))
    .await
    .unwrap();
    expect_bye(&mut w, BYE_UNAUTHORIZED).await;
    silent(&mut a1, 200).await;

    // upgrades refused before the socket opens
    let status = |r: Result<_, tokio_tungstenite::tungstenite::Error>| match r {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => r.status().as_u16(),
        Ok(_) => panic!("upgraded"),
        Err(e) => panic!("{e:?}"),
    };
    let base = relay.ws_url();
    let no_token = format!("{base}{}", own_ws_path(&key(2), None));
    assert_eq!(status(tokio_tungstenite::connect_async(no_token).await), 401);
    let bad_token = format!("{base}{}", own_ws_path(&key(2), Some("x.y.z")));
    assert_eq!(status(tokio_tungstenite::connect_async(bad_token).await), 401);
    let old = format!("{base}/ws/own?machine={}&token={ann}", m(2));
    assert_eq!(status(tokio_tungstenite::connect_async(old).await), 400);
    for bad in ["/ws/ownx", "/ws/own/"] {
        let u = format!("{base}{bad}?key={}&token={ann}", Bytes32(key(2)).to_base64url());
        assert_eq!(status(tokio_tungstenite::connect_async(u).await), 404, "{bad}");
    }
    relay.shutdown().await;
}

#[tokio::test]
async fn own_identity_over_http() {
    let relay = spawn(DevRelayConfig::default()).await.unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let body = json!({"machine_id": m(4)});
    let (st, _) = http(&relay, "POST", "/api/identity/own", None, Some(body.clone())).await;
    assert_eq!(st, 401);
    let (st, v) = http(&relay, "POST", "/api/identity/own", Some(&ann), Some(body)).await;
    assert_eq!(st, 200, "{v}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let c: IdentityClaims = jwt_verify_jwks(
        v["identity_token"].as_str().unwrap(),
        &relay.jwks,
        &own_audience(&user("ann@example.com")),
        now,
    )
    .unwrap();
    assert_eq!(
        (c.sub, c.mk, c.iss),
        (user("ann@example.com"), m(4), relay.url.clone())
    );
    relay.shutdown().await;
}

/// What an account may do is asked again once it proved its key: whoever is taken off the list while their
/// socket waits is not in the room.
#[tokio::test]
async fn a_socket_that_waits_with_its_proof_gets_no_more_than_it_may_then() {
    let relay = spawn(DevRelayConfig {
        plan: Some(smurg_relay_dev::PlanConfig::new(1)),
        ..DevRelayConfig::default()
    })
    .await
    .unwrap();
    let ann = login(&relay, "ann@example.com").await;
    let bob = login(&relay, "bob@example.com").await;
    claim(&relay, &ann).await;
    let who = smurg_proto::relay::member_hash(&ws_id(), &UserId::new("dev:bob@example.com").unwrap());
    let report = async |version: u64, members: Vec<&str>| {
        let body = json!({"workspace_id": ws_id(), "version": version, "members": members});
        let (st, v) = http(&relay, "POST", "/api/workspaces/members", Some(&ann), Some(body)).await;
        assert_eq!(st, 200, "{v}");
    };
    report(1, vec![&who]).await;
    let mut in_time = connect(&relay, &bob, 2).await;
    assert!(matches!(next_ctl(&mut in_time).await, RelayMsg::Hello { .. }));
    let (mut late, rk, n) = open(&relay, &bob, 3).await;
    report(2, vec![]).await;
    expect_bye(&mut in_time, BYE_NOT_A_MEMBER).await;
    late.send(prove_msg(&secret(3), &key(3), &rk, &n)).await.unwrap();
    assert!(matches!(next_ctl(&mut late).await, RelayMsg::Hello { .. }));
    expect_bye(&mut late, BYE_NOT_A_MEMBER).await;
    relay.shutdown().await;
}
