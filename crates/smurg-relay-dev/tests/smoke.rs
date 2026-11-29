//! A smoke test against any running relay with the dev login on (for example the Worker under
//! `wrangler dev --env dev`):
//!
//! ```sh
//! SMURG_RELAY_SMOKE_URL=http://127.0.0.1:8787 cargo test -p smurg-relay-dev --test smoke -- --ignored
//! ```
//!
//! Without the variable it runs against an in-process dev relay.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers panic on failure

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use smurg_proto::ids::{MachineId, WorkspaceId};
use smurg_proto::relay::{
    BYE_REPLACED, BYE_UNAUTHORIZED, Bytes32, IdentityClaims, Jwks, MachineMsg, RelayMsg, admission_mac,
    decode_frame, encode_frame, identity_audience, jwt_verify_jwks, ws_path, x25519_public_key,
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn http(
    base: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let host = base.trim_start_matches("http://");
    let mut s = TcpStream::connect(host).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let auth = token
        .map(|t| format!("authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-type: application/json\r\n{auth}content-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let status: u16 = text.split(' ').nth(1).unwrap().parse().unwrap();
    let raw = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    // tolerate a chunked body: take the JSON between the first '{' and the last '}'
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b >= a => &raw[a..=b],
        _ => "",
    };
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

async fn next_msg(ws: &mut Ws) -> Message {
    loop {
        match timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out")
            .expect("closed")
            .expect("error")
        {
            Message::Ping(_) | Message::Pong(_) => continue,
            m => return m,
        }
    }
}

async fn ctl(ws: &mut Ws) -> RelayMsg {
    match next_msg(ws).await {
        Message::Text(t) => RelayMsg::from_json(t.as_str()).unwrap(),
        other => panic!("expected a control message, got {other:?}"),
    }
}

/// Opens a room socket with `key` and reads the challenge.
async fn open(ws_base: &str, wsid: &WorkspaceId, token: &str, key: &[u8; 32]) -> (Ws, [u8; 32], [u8; 32]) {
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}{}", ws_path(wsid, key, Some(token))))
            .await
            .unwrap();
    match ctl(&mut ws).await {
        RelayMsg::Challenge { relay_key, nonce } => (ws, relay_key.0, nonce.0),
        other => panic!("expected the challenge, got {other:?}"),
    }
}

/// The `prove` frame: `secret` answers for `key`.
fn prove(wsid: &WorkspaceId, secret: &[u8; 32], key: &[u8; 32], rk: &[u8; 32], n: &[u8; 32]) -> Message {
    let mac = admission_mac(secret, rk, wsid, n, key, rk).unwrap();
    Message::Text(MachineMsg::Prove { mac: Bytes32(mac) }.to_json().unwrap().into())
}

/// A room socket of the machine with private key `secret`, admitted.
async fn join(ws_base: &str, wsid: &WorkspaceId, token: &str, secret: &[u8; 32]) -> Ws {
    let key = x25519_public_key(secret);
    let (mut ws, rk, n) = open(ws_base, wsid, token, &key).await;
    ws.send(prove(wsid, secret, &key, &rk, &n)).await.unwrap();
    ws
}

async fn expect_unauthorized(ws: &mut Ws) {
    assert!(matches!(
        ctl(ws).await,
        RelayMsg::Bye {
            code: BYE_UNAUTHORIZED,
            ..
        }
    ));
}

async fn smoke(base: &str) {
    let ws_base = base.replacen("http://", "ws://", 1);
    let mut seed = [0u8; 16];
    getrandom::fill(&mut seed).unwrap();
    let wsid = WorkspaceId::from_random_bytes(seed);
    let login = |email: &'static str| async move {
        let (st, v) = http(
            base,
            "POST",
            "/api/dev/login",
            None,
            Some(json!({"name": email, "email": email})),
        )
        .await;
        assert_eq!(st, 200, "{v}");
        v["session_token"].as_str().unwrap().to_string()
    };
    let ann = login("ann@example.com").await;
    let bob = login("bob@example.com").await;
    let (st, v) = http(
        base,
        "POST",
        "/api/workspaces",
        Some(&ann),
        Some(json!({"workspace_id": wsid})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = http(
        base,
        "POST",
        "/api/workspaces",
        Some(&bob),
        Some(json!({"workspace_id": wsid})),
    )
    .await;
    assert_eq!(st, 409);
    let (st, v) = http(
        base,
        "POST",
        "/api/identity",
        Some(&bob),
        Some(json!({"workspace_id": wsid, "machine_id": MachineId::from_bytes([2; 16])})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let (_, jwks) = http(base, "GET", "/.well-known/jwks.json", None, None).await;
    let jwks: Jwks = serde_json::from_value(jwks).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let c: IdentityClaims = jwt_verify_jwks(
        v["identity_token"].as_str().unwrap(),
        &jwks,
        &identity_audience(&wsid),
        now,
    )
    .unwrap();
    assert_eq!(c.sub.as_str(), "dev:bob@example.com");

    let (s1, s2) = ([1u8; 32], [2u8; 32]);
    let (k1, k2) = (x25519_public_key(&s1), x25519_public_key(&s2));
    let (m1, m2) = (MachineId::from_noise_key(&k1), MachineId::from_noise_key(&k2));
    let mut a = join(&ws_base, &wsid, &ann, &s1).await;
    assert!(matches!(ctl(&mut a).await, RelayMsg::Hello { ref peers, .. } if peers.is_empty()));
    // an outsider cannot take bob's id without bob's key, and hears nothing before a proof
    let mal = login("mallory@example.com").await;
    let (mut squat, rk, n) = open(&ws_base, &wsid, &mal, &k2).await;
    squat.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    squat.send(prove(&wsid, &[66; 32], &k2, &rk, &n)).await.unwrap();
    // (the Worker's runtime may answer the ping with a pong before the bye; nothing else)
    loop {
        match ctl(&mut squat).await {
            RelayMsg::Pong => continue,
            RelayMsg::Bye { code, .. } => {
                assert_eq!(code, BYE_UNAUTHORIZED);
                break;
            }
            other => panic!("an unproven socket got {other:?}"),
        }
    }
    let mut b = join(&ws_base, &wsid, &bob, &s2).await;
    match ctl(&mut b).await {
        RelayMsg::Hello {
            peers, owner_user, ..
        } => {
            assert_eq!(owner_user.as_str(), "dev:ann@example.com");
            assert_eq!(peers.len(), 1);
            assert!(peers[0].owner);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(ctl(&mut a).await, RelayMsg::PeerOnline { machine, owner: false, .. } if machine == m2));
    a.send(Message::Binary(
        encode_frame(&m2, b"over the relay").unwrap().into(),
    ))
    .await
    .unwrap();
    match next_msg(&mut b).await {
        Message::Binary(f) => assert_eq!(decode_frame(&f).unwrap(), (m1, &b"over the relay"[..])),
        other => panic!("{other:?}"),
    }
    b.send(Message::Binary(encode_frame(&m1, b"back").unwrap().into()))
        .await
        .unwrap();
    match next_msg(&mut a).await {
        Message::Binary(f) => assert_eq!(decode_frame(&f).unwrap(), (m2, &b"back"[..])),
        other => panic!("{other:?}"),
    }
    a.send(Message::Binary(
        encode_frame(&MachineId::from_bytes([9; 16]), b"x")
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    assert!(matches!(ctl(&mut a).await, RelayMsg::Unreachable { .. }));
    a.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    assert_eq!(ctl(&mut a).await, RelayMsg::Pong);
    // replace: bob connects m2 again
    let mut b2 = join(&ws_base, &wsid, &bob, &s2).await;
    assert!(matches!(
        ctl(&mut b).await,
        RelayMsg::Bye {
            code: BYE_REPLACED,
            ..
        }
    ));
    assert!(matches!(ctl(&mut b2).await, RelayMsg::Hello { .. }));
    assert_eq!(ctl(&mut a).await, RelayMsg::PeerOffline { machine: m2 });
    assert!(matches!(ctl(&mut a).await, RelayMsg::PeerOnline { machine, .. } if machine == m2));
    b2.close(None).await.unwrap();
    assert_eq!(ctl(&mut a).await, RelayMsg::PeerOffline { machine: m2 });
    // a socket that never answers is closed after the timeout (10 s); a proof replayed from another
    // socket's challenge is refused
    let (mut slow, rk, n) = open(&ws_base, &wsid, &mal, &k2).await;
    let (mut replay, _, _) = open(&ws_base, &wsid, &mal, &k2).await;
    replay.send(prove(&wsid, &s2, &k2, &rk, &n)).await.unwrap();
    expect_unauthorized(&mut replay).await;
    let started = std::time::Instant::now();
    match timeout(Duration::from_secs(20), slow.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => assert!(matches!(
            RelayMsg::from_json(t.as_str()).unwrap(),
            RelayMsg::Bye {
                code: BYE_UNAUTHORIZED,
                ..
            }
        )),
        other => panic!("expected bye 4006 for the silent socket, got {other:?}"),
    }
    assert!(started.elapsed() >= Duration::from_secs(8));
    // a never sees any of the unproven sockets
    a.send(Message::Text(r#"{"t":"ping"}"#.into())).await.unwrap();
    assert_eq!(ctl(&mut a).await, RelayMsg::Pong);
}

#[tokio::test]
async fn smoke_in_process() {
    let relay = smurg_relay_dev::spawn(smurg_relay_dev::DevRelayConfig::default())
        .await
        .unwrap();
    smoke(&relay.url).await;
    relay.shutdown().await;
}

#[tokio::test]
#[ignore = "needs SMURG_RELAY_SMOKE_URL (a running relay with the dev login on)"]
async fn smoke_external() {
    let url = std::env::var("SMURG_RELAY_SMOKE_URL").expect("SMURG_RELAY_SMOKE_URL");
    smoke(url.trim_end_matches('/')).await;
}
