//! `smurg-proto`: the wire contract of smurg 0.8.0.
//!
//! Every other part of smurg (the relay, the daemon, the `smurg` executable and the hosted page's core) builds
//! against the types in this crate. The modules follow `docs/design/v0.8.0/DESIGN.md`:
//!
//! | Module | DESIGN.md | What |
//! |---|---|---|
//! | [`ids`] | 4, 8 | workspace, machine, user, session, mail, task, invite and inbox ids |
//! | [`roster`] | 4 | the signed member and machine list |
//! | [`invite`] | 4 | invite links, `invite_id` and `psk` derivation |
//! | [`noise`] | 6 | the Noise handshake and the record/message framing (feature `noise`) |
//! | [`relay`] | 4, 5 | relay control frames, binary frames, HTTP bodies, limits, EdDSA JWTs |
//! | [`types`] | 7, 8, 10 | sessions, addresses, mail, tasks, grants, the inbox, worktrees, files |
//! | [`peer`] | 6, 10 | machine-to-machine messages inside the Noise channel |
//! | [`own`] | 6a | messages between the computers of one account |
//! | [`local`] | 11 | the local API between the interface/CLI and the daemon |
//! | [`local_tcp`] | 11a | the handshake of the local connection on Windows |
//! | [`check`] | 3 | the checks of what another machine sent |
//! | [`error`] | | the crate's error type and the shared error codes |
//!
//! Cargo features:
//! - `noise` (default): the [`noise`] module (needs `snow`, in pure Rust: the web app uses it too).
//! - `rand` (default): `generate()` helpers that use the operating system's RNG (`getrandom`). Without
//!   it every random value is passed in by the caller (`from_random_bytes`-style constructors).
//! - `ts`: `ts_rs::TS` derives on the local API and the shared types; `cargo test -p smurg-proto
//!   --features ts --test export_ts` writes the TypeScript definitions for the interface (`apps/web`).
//!
//! Time values are `u64` milliseconds since the Unix epoch unless a field says otherwise (JWT claims use
//! seconds, as RFC 7519 does).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod check;
pub mod error;
pub mod ids;
pub mod invite;
pub mod local;
pub mod local_tcp;
#[cfg(feature = "noise")]
pub mod noise;
pub mod own;
pub mod peer;
pub mod relay;
pub mod roster;
pub mod types;

mod b64;
mod hash;

pub use b64::Base64Bytes;
pub use ed25519_dalek::{SigningKey, VerifyingKey};
pub use error::{Error, ErrorCode, Result};

/// The protocol number of this crate, sent in [`peer::Hello::protocol`]. Equal to [`peer::PROTOCOL`].
pub const PROTOCOL: u32 = peer::PROTOCOL;
