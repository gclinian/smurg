//! `smurg-relay-core`: the smurg relay's logic without I/O (DESIGN.md sections 4 and 5).
//!
//! Two shells run it: the native dev relay (`smurg-relay-dev`, tokio) and the Cloudflare Worker
//! (`smurg-relay-worker`, WASM). Everything they share is here:
//!
//! - [`room`]: one workspace's room, a state machine returning [`room::Effect`]s.
//! - [`admission`]: the proof of the machine key a socket must give before it joins a room.
//! - [`router`]: every HTTP route over plain [`http::Request`] / [`http::Response`] values, and
//!   [`router::Relay::admit`] for the room socket's checks.
//! - [`auth`]: configuration, accounts, session / identity / OAuth transaction tokens.
//! - [`device`]: the device-code login's records, user codes and rate-limit windows.
//! - [`oidc`]: the checks of Google's id token.
//! - [`platform`]: what a shell provides: [`platform::Storage`], [`platform::Clock`],
//!   [`platform::Random`], [`platform::OidcClient`].
//! - [`memory`]: an in-memory [`platform::Storage`] (the dev relay, tests).
//! - [`contacts`]: the addresses of the people who agreed to be written to, and how the mailing service
//!   gets them.
//! - [`plan`]: who may be in a workspace's room besides its owner, on a relay that charges for shared
//!   workspaces.
//! - [`billing`]: the payment service of such a relay.
//! - [`notices`]: the mails about the plan.
//! - [`stats`]: what the relay counts for the maintainer's statistics, and [`stats::Stats`], where a
//!   shell keeps it.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod admission;
pub mod auth;
pub mod billing;
pub mod contacts;
pub mod device;
pub mod http;
pub mod memory;
pub mod notices;
pub mod oidc;
mod pages;
pub mod plan;
pub mod platform;
pub mod room;
pub mod router;
pub mod stats;

pub use admission::{PendingProof, ProofOutcome, SocketState};
pub use auth::{Account, GoogleConfig, RelayConfig};
pub use billing::BillingConfig;
pub use contacts::ContactsConfig;
pub use http::{Request, Response};
pub use plan::PlanConfig;
pub use platform::{
    BoxFuture, Clock, JsonApi, MaybeSend, MaybeSync, NoOidc, OidcClient, OutboundRequest, OutboundResponse,
    Random, Storage, StorageError,
};
pub use room::{Access, Attachment, ConnId, Connected, Effect, Frame, Room};
pub use router::{Admission, Relay};
pub use stats::Stats;

#[cfg(test)]
mod tests;
