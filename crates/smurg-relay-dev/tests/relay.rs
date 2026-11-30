//! The dev relay with real WebSocket clients.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::relay::{
    BYE_ACCOUNT_FULL, BYE_BAD_FRAME, BYE_REPLACED, BYE_UNAUTHORIZED, Bytes32, IdentityClaims, Jwks,
    MAX_FRAME_BYTES, MAX_MACHINES_PER_ACCOUNT, MachineMsg, RelayMsg, admission_mac, decode_frame,
    encode_frame, identity_audience, jwt_verify_jwks, ws_path, x25519_public_key,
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
