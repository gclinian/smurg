//! `smurg-site`: what https://smurg.ai is made from.
//!
//! - [`downloads`]: the files of a release and the site's addresses for them. The Worker
//!   (`crates/smurg-site-worker`) answers `/download/<name>` from this list.
//! - [`build`]: the generator. It writes the pages of both languages from the templates and
//!   strings in `apps/site/` (run as `cargo run -p smurg-site -- build`).

#![forbid(unsafe_code)]

pub mod build;
pub mod downloads;
