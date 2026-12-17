//! `smurg-web`: the core of the web app (section 12a).
//!
//! A browser that runs the web app is a machine of its own: it has a key, it sits in the rooms of the
//! relay, and it keeps the same Noise channels with the computers of a workspace as a daemon does. To
//! the page it speaks the daemon's local API (section 11), so the page is the same as everywhere; what
//! only a computer can do (sessions, folders, agents of its own) it refuses.
//!
//! Nothing here does I/O: [`Node::input`] takes what happened (a line of the page, a socket's message, an
//! HTTP answer, the time) and answers what to do ([`Out`]). In the browser a small shell (`wasm`, and
//! `web/` of the UI) does it; the tests drive the same code against real daemons.

#![warn(missing_docs)]

mod chan;
mod join;
mod member;
mod node;
mod ops;
mod own;
mod room;
#[cfg(target_arch = "wasm32")]
mod wasm;

pub use node::{Config, In, Node, Out};
