//! `smurg-files`: the file tree and the shared editor's documents of one machine (DESIGN.md section 10).
//!
//! | Module | What |
//! |---|---|
//! | [`guard`] | [`Roots`] and the path guard: every path stays inside its folder (the security boundary) |
//! | [`tree`] | [`FileTree`]: `files.list/read/write/create/rename/delete` |
//! | [`watch`] | [`FileWatcher`]: coalesced [`FilesChanged`] notifications |
//! | [`docs`] | [`Docs`]: one `yrs` document per open text file, y-protocols sync and awareness, disk rules |
//!
//! The crate does not know the daemon. The daemon checks the caller's grant, then calls the function
//! that matches the op with the caller's [`Role`](smurg_proto::types::Role) (the machine's owner passes
//! `Role::Agent`); every function checks the role again. Results are values; [`Docs`] returns the
//! messages to send ([`Delivery`]) and has one channel for what happens without a request. The
//! `README.md` next to this crate maps every `files.*` / `doc.*` op and `PeerReq` variant to its call.
//!
//! Unix only (it relies on `openat` with `O_NOFOLLOW`).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(not(unix))]
compile_error!("smurg-files needs a Unix system (openat, O_NOFOLLOW)");

pub mod docs;
pub mod error;
pub mod guard;
mod ignores;
mod textdiff;
pub mod tree;
pub mod watch;

pub use docs::{
    AwarenessEntry, ClientKey, Delivery, DocMsg, DocOpened, Docs, DocsConfig, SyncReply, TEXT_NAME,
    awareness_entries, awareness_removal, sync_message_update,
};
pub use error::{FilesError, Result};
pub use guard::{Located, Roots, SECRET_FOLDERS, is_git_name, is_secret_name, is_secret_path};
pub use ignores::IgnoreOptions;
pub use tree::{Access, FileData, FileTree, MAX_LIST_ENTRIES, is_binary, require};
pub use watch::{FileWatcher, FilesChanged, WatchOptions};
