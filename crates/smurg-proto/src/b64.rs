//! Base64 helpers and the [`Base64Bytes`] newtype used for bytes in JSON.

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Bytes that serialize as a standard base64 string (with padding) in JSON, as the local API wants
/// (section 11: "Bytes (terminal data, document updates) are base64 strings"). In TypeScript it is a
/// `string`; decode it with `atob` or `Uint8Array.fromBase64`.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
pub struct Base64Bytes(pub Vec<u8>);

impl Base64Bytes {
    /// Wraps bytes.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Base64Bytes(bytes.into())
    }

    /// The bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// Unwraps the bytes.
    pub fn into_inner(self) -> Vec<u8> {
        self.0
    }

    /// The base64 text.
    pub fn to_base64(&self) -> String {
        BASE64_STANDARD.encode(&self.0)
    }

    /// Parses base64 text (standard alphabet, padding required).
    pub fn from_base64(s: &str) -> crate::Result<Self> {
        BASE64_STANDARD
            .decode(s)
            .map(Base64Bytes)
            .map_err(crate::Error::decode)
    }
}

impl std::fmt::Debug for Base64Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Base64Bytes({} bytes)", self.0.len())
    }
}

impl From<Vec<u8>> for Base64Bytes {
    fn from(v: Vec<u8>) -> Self {
        Base64Bytes(v)
    }
}

impl From<&[u8]> for Base64Bytes {
    fn from(v: &[u8]) -> Self {
        Base64Bytes(v.to_vec())
    }
}

impl AsRef<[u8]> for Base64Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Serialize for Base64Bytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_base64())
    }
}

impl<'de> Deserialize<'de> for Base64Bytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Base64Bytes::from_base64(&s).map_err(serde::de::Error::custom)
    }
}

/// base64url without padding (invites, fingerprints, JWT parts, JWK `x`).
pub(crate) fn url_encode(bytes: &[u8]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Parses base64url without padding; rejects padding and non-canonical trailing bits.
pub(crate) fn url_decode(s: &str) -> crate::Result<Vec<u8>> {
    BASE64_URL_SAFE_NO_PAD.decode(s).map_err(crate::Error::decode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_a_base64_string() {
        let b = Base64Bytes::new(b"hi\x00\xff".to_vec());
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(json, "\"aGkA/w==\"");
        assert_eq!(serde_json::from_str::<Base64Bytes>(&json).unwrap(), b);
        assert!(serde_json::from_str::<Base64Bytes>("\"%%%\"").is_err());
    }

    #[test]
    fn url_round_trip() {
        let s = url_encode(&[0xfb, 0xff]);
        assert_eq!(s, "-_8");
        assert_eq!(url_decode(&s).unwrap(), vec![0xfb, 0xff]);
        assert!(url_decode("-_8=").is_err());
    }
}
