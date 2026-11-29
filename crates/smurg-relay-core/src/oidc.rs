//! Reading Google's token endpoint answer.
//!
//! The id token arrives over the relay's own TLS connection to Google's token endpoint, in exchange for
//! a code bound to this login by PKCE. OpenID Connect Core 1.0 section 3.1.3.7 (item 6) lets a client
//! rely on that TLS server validation instead of checking the token's signature, so the relay does not
//! fetch Google's JWKS (which would need RSA in WASM); it checks every claim: `iss`, `aud`, `azp`,
//! `exp`, `nonce`, `sub`, and uses the email only when `email_verified` is true.

use crate::auth::{Account, GoogleConfig};
use crate::platform::OutboundResponse;
use crate::router::{LEEWAY, google_account};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::Value;
use subtle::ConstantTimeEq;

/// The largest token endpoint answer the relay reads.
const MAX_ANSWER: usize = 64 * 1024;

/// Why Google's answer was refused (for the operator's log; never contains tokens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcError(pub String);

fn bad(s: &str) -> OidcError {
    OidcError(s.to_string())
}

/// The account of a token endpoint answer, after checking the id token's claims.
pub fn account_from_token_response(
    google: &GoogleConfig,
    res: &OutboundResponse,
    nonce: &str,
    now_secs: u64,
) -> Result<Account, OidcError> {
    if res.body.len() > MAX_ANSWER {
        return Err(bad("token answer too large"));
    }
    let v: Value = serde_json::from_slice(&res.body).map_err(|_| bad("token answer is not JSON"))?;
    if !(200..300).contains(&res.status) {
        let e = v.get("error").and_then(Value::as_str).unwrap_or("error");
        return Err(OidcError(format!(
            "token endpoint: HTTP {} {}",
            res.status,
            e.chars().take(64).collect::<String>()
        )));
    }
    let id_token = v
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("no id_token"))?;
    check_id_token(google, id_token, nonce, now_secs)
}

/// Checks the claims of an id token received from the token endpoint.
pub fn check_id_token(
    google: &GoogleConfig,
    id_token: &str,
    nonce: &str,
    now_secs: u64,
) -> Result<Account, OidcError> {
    if id_token.len() > 16 * 1024 {
        return Err(bad("id_token too long"));
    }
    let mut parts = id_token.split('.');
    let (Some(_h), Some(p), Some(_s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(bad("id_token is not a JWS"));
    };
    let payload = BASE64_URL_SAFE_NO_PAD
        .decode(p.trim_end_matches('='))
        .map_err(|_| bad("id_token payload"))?;
    let c: Value = serde_json::from_slice(&payload).map_err(|_| bad("id_token claims"))?;
    let iss = c.get("iss").and_then(Value::as_str).ok_or_else(|| bad("iss"))?;
    if !google.issuers.iter().any(|i| i == iss) {
        return Err(bad("iss"));
    }
    let aud_ok = match c.get("aud") {
        Some(Value::String(a)) => *a == google.client_id,
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some(&google.client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err(bad("aud"));
    }
    if let Some(azp) = c.get("azp")
        && azp.as_str() != Some(google.client_id.as_str())
    {
        return Err(bad("azp"));
    }
    let exp = c.get("exp").and_then(Value::as_u64).ok_or_else(|| bad("exp"))?;
    if now_secs >= exp.saturating_add(LEEWAY) {
        return Err(bad("expired"));
    }
    if let Some(iat) = c.get("iat").and_then(Value::as_u64)
        && iat > now_secs + LEEWAY
    {
        return Err(bad("iat in the future"));
    }
    let got_nonce = c.get("nonce").and_then(Value::as_str).unwrap_or("");
    if !bool::from(got_nonce.as_bytes().ct_eq(nonce.as_bytes())) || nonce.is_empty() {
        return Err(bad("nonce"));
    }
    let sub = c.get("sub").and_then(Value::as_str).ok_or_else(|| bad("sub"))?;
    if sub.is_empty() || sub.len() > 100 || !sub.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(bad("sub"));
    }
    let email = if c.get("email_verified").and_then(Value::as_bool) == Some(true) {
        c.get("email")
            .and_then(Value::as_str)
            .filter(|e| e.len() <= 120 && e.contains('@'))
    } else {
        None
    };
    let name = c.get("name").and_then(Value::as_str);
    google_account(sub, name, email).ok_or_else(|| bad("unusable identity"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn fake_id_token(claims: &Value) -> String {
        let h = BASE64_URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"g"}"#);
        let p = BASE64_URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        format!("{h}.{p}.c2ln")
    }

    fn g() -> GoogleConfig {
        GoogleConfig::new("cid", "secret")
    }

    fn good() -> Value {
        json!({"iss":"https://accounts.google.com","aud":"cid","azp":"cid","sub":"123","exp":2000,"iat":1000,
               "nonce":"n1","email":"a@b.c","email_verified":true,"name":"Ann"})
    }

    #[test]
    fn accepts_good_claims() {
        let a = check_id_token(&g(), &fake_id_token(&good()), "n1", 1500).unwrap();
        assert_eq!(a.user.as_str(), "google:123");
        assert_eq!(a.email, "a@b.c");
        assert_eq!(a.name, "Ann");
    }

    #[test]
    fn refuses_bad_claims() {
        let cases: Vec<(&str, Value)> = vec![
            ("iss", json!("https://evil")),
            ("aud", json!("other")),
            ("azp", json!("other")),
            ("exp", json!(100)),
            ("nonce", json!("n2")),
            ("sub", json!("")),
        ];
        for (k, v) in cases {
            let mut c = good();
            c[k] = v;
            assert!(
                check_id_token(&g(), &fake_id_token(&c), "n1", 1500).is_err(),
                "{k}"
            );
        }
        let mut c = good();
        c["email_verified"] = json!(false);
        assert_eq!(
            check_id_token(&g(), &fake_id_token(&c), "n1", 1500)
                .unwrap()
                .email,
            ""
        );
        let mut c = good();
        c["aud"] = json!(["x", "cid"]);
        assert!(check_id_token(&g(), &fake_id_token(&c), "n1", 1500).is_ok());
        assert!(check_id_token(&g(), "a.b", "n1", 1500).is_err());
        let res = OutboundResponse {
            status: 400,
            body: br#"{"error":"invalid_grant"}"#.to_vec(),
        };
        assert!(account_from_token_response(&g(), &res, "n1", 1500).is_err());
    }
}
