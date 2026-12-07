//! The crate's error type ([`Error`]) and the stable error codes ([`ErrorCode`]) shared by the peer
//! protocol ([`crate::peer::PeerError`]), the local API ([`crate::local::ErrorBody`]) and the CLI's
//! `error: <code>: <message>` line.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The result type of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A stable, machine-readable error code. On the wire it is the `snake_case` string of
/// [`ErrorCode::as_str`]; new codes may be added, so a reader keeps unknown codes as
/// [`ErrorCode::Internal`] only after logging them (serde fails on unknown codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request is malformed or a parameter is invalid.
    BadRequest,
    /// The op name is not known.
    UnknownOp,
    /// Missing or wrong credentials (owner token, session token, bearer token).
    Unauthorized,
    /// The caller's grant does not allow this (section 3 rule 2).
    Forbidden,
    /// The op needs the owner token, or the owner token came from a process of a session that may not use
    /// it (section 3 rule 5).
    OwnerOnly,
    /// The named thing does not exist.
    NotFound,
    /// The thing exists already, or the state does not allow the change (for example a dirty worktree).
    Conflict,
    /// A size limit was exceeded.
    TooLarge,
    /// The other machine is not reachable right now.
    Unavailable,
    /// The two sides speak different protocol numbers.
    ProtocolMismatch,
    /// A wait ended without an answer.
    Timeout,
    /// The daemon has no account; run `smurg login`.
    NotLoggedIn,
    /// No workspace matches (or more than one does and none was named).
    NoWorkspace,
    /// An id does not have the expected form.
    InvalidId,
    /// An address does not parse.
    InvalidAddress,
    /// An invite link does not parse, is expired or used up, or does not match the workspace key.
    InvalidInvite,
    /// A signature does not verify.
    BadSignature,
    /// A roster is older than the one held, or is for another workspace.
    StaleRoster,
    /// A JWT is malformed or its signature does not verify.
    TokenInvalid,
    /// A JWT has expired.
    TokenExpired,
    /// A JWT is for another audience.
    TokenAudience,
    /// The Noise handshake or a transport record failed.
    Noise,
    /// A record or message violates the framing rules.
    Framing,
    /// Encoding failed.
    Encode,
    /// Decoding failed.
    Decode,
    /// Randomness was not available.
    Random,
    /// The CLI could not reach the daemon (exit code 3).
    DaemonNotRunning,
    /// Anything else.
    Internal,
}

impl ErrorCode {
    /// The wire string of this code, for example `"forbidden"`.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::UnknownOp => "unknown_op",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::OwnerOnly => "owner_only",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Conflict => "conflict",
            ErrorCode::TooLarge => "too_large",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::ProtocolMismatch => "protocol_mismatch",
            ErrorCode::Timeout => "timeout",
            ErrorCode::NotLoggedIn => "not_logged_in",
            ErrorCode::NoWorkspace => "no_workspace",
            ErrorCode::InvalidId => "invalid_id",
            ErrorCode::InvalidAddress => "invalid_address",
            ErrorCode::InvalidInvite => "invalid_invite",
            ErrorCode::BadSignature => "bad_signature",
            ErrorCode::StaleRoster => "stale_roster",
            ErrorCode::TokenInvalid => "token_invalid",
            ErrorCode::TokenExpired => "token_expired",
            ErrorCode::TokenAudience => "token_audience",
            ErrorCode::Noise => "noise",
            ErrorCode::Framing => "framing",
            ErrorCode::Encode => "encode",
            ErrorCode::Decode => "decode",
            ErrorCode::Random => "random",
            ErrorCode::DaemonNotRunning => "daemon_not_running",
            ErrorCode::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The error type of every fallible function in this crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An id string does not have the form of its kind.
    #[error("invalid {kind} id: {value:?}")]
    InvalidId {
        /// The id kind, for example `"workspace"`.
        kind: &'static str,
        /// The rejected text (truncated to 80 characters).
        value: String,
    },
    /// An address or a name does not parse.
    #[error("invalid address: {0}")]
    InvalidAddress(String),
    /// An invite link is malformed or does not match.
    #[error("invalid invite: {0}")]
    InvalidInvite(String),
    /// A signature does not verify, or a key is malformed.
    #[error("bad signature: {0}")]
    BadSignature(String),
    /// A roster is valid but must not replace the one held.
    #[error("stale roster: {0}")]
    StaleRoster(String),
    /// A roster's content breaks a rule (duplicate ids, a machine of an unknown member, ...).
    #[error("invalid roster: {0}")]
    InvalidRoster(String),
    /// A JWT is malformed or its signature does not verify.
    #[error("invalid token: {0}")]
    TokenInvalid(String),
    /// A JWT's `exp` has passed.
    #[error("token expired")]
    TokenExpired,
    /// A JWT's `aud` is not the expected one.
    #[error("token audience mismatch: expected {expected:?}, got {got:?}")]
    TokenAudience {
        /// The audience the verifier wanted.
        expected: String,
        /// The audience in the token.
        got: String,
    },
    /// The Noise handshake or a transport record failed.
    #[error("noise: {0}")]
    Noise(String),
    /// A relay frame, record or message violates the framing rules.
    #[error("framing: {0}")]
    Framing(String),
    /// A size limit was exceeded.
    #[error("too large: {0}")]
    TooLarge(String),
    /// The peer speaks another protocol number.
    #[error("protocol mismatch: we speak {ours}, the peer speaks {theirs}")]
    ProtocolMismatch {
        /// Our protocol number.
        ours: u32,
        /// The peer's protocol number.
        theirs: u32,
    },
    /// Encoding (MessagePack or JSON) failed.
    #[error("encode: {0}")]
    Encode(String),
    /// Decoding (MessagePack, JSON, base64, hex) failed.
    #[error("decode: {0}")]
    Decode(String),
    /// The operating system's RNG failed.
    #[error("random: {0}")]
    Random(String),
}

impl Error {
    /// The stable code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Error::InvalidId { .. } => ErrorCode::InvalidId,
            Error::InvalidAddress(_) => ErrorCode::InvalidAddress,
            Error::InvalidInvite(_) => ErrorCode::InvalidInvite,
            Error::BadSignature(_) => ErrorCode::BadSignature,
            Error::StaleRoster(_) => ErrorCode::StaleRoster,
            Error::InvalidRoster(_) => ErrorCode::BadRequest,
            Error::TokenInvalid(_) => ErrorCode::TokenInvalid,
            Error::TokenExpired => ErrorCode::TokenExpired,
            Error::TokenAudience { .. } => ErrorCode::TokenAudience,
            Error::Noise(_) => ErrorCode::Noise,
            Error::Framing(_) => ErrorCode::Framing,
            Error::TooLarge(_) => ErrorCode::TooLarge,
            Error::ProtocolMismatch { .. } => ErrorCode::ProtocolMismatch,
            Error::Encode(_) => ErrorCode::Encode,
            Error::Decode(_) => ErrorCode::Decode,
            Error::Random(_) => ErrorCode::Random,
        }
    }

    pub(crate) fn invalid_id(kind: &'static str, value: &str) -> Self {
        Error::InvalidId {
            kind,
            value: value.chars().take(80).collect(),
        }
    }

    pub(crate) fn decode(e: impl fmt::Display) -> Self {
        Error::Decode(e.to_string())
    }

    pub(crate) fn encode(e: impl fmt::Display) -> Self {
        Error::Encode(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_serialize_as_their_strings() {
        for code in [
            ErrorCode::Forbidden,
            ErrorCode::OwnerOnly,
            ErrorCode::DaemonNotRunning,
        ] {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
        }
        assert_eq!(Error::TokenExpired.code(), ErrorCode::TokenExpired);
        assert_eq!(Error::invalid_id("x", "y").code().as_str(), "invalid_id");
    }
}
