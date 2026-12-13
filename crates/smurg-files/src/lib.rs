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
//! # What another machine may not touch
//!
//! The daemon calls with [`Access::peer`] for every request from another machine. Two rules apply on
//! top of the role, both checked on the path as named and again on the path it resolves to (so a link
//! cannot lead in), at any depth, with names folded (letter case, trailing dots and spaces, zero-width
//! and bidi characters):
//!
//! - **Secrets** ([`is_secret_name`], [`is_secret_path`]): never listed, read, opened or changed by a
//!   peer of any role. `.env` and `.env.*`; the folders `.ssh`, `.aws`, `.gnupg`, `.docker`, `.kube`,
//!   `.smurg`; the files `.netrc`, `.git-credentials`, `.npmrc`, `.pypirc`, `.claude.json`,
//!   `.credentials.json` (so `.claude/.credentials.json`); `.config/gh`; names ending in `.pem` or
//!   `.key`; names starting with `id_rsa`, `id_ed25519`, `id_ecdsa`.
//! - **Tool configuration** ([`is_tool_config_name`]), for every peer below the `agent` role
//!   ([`Access::protect_tool_config`]): readable, but never written, created, renamed (either end),
//!   deleted or edited as a document. The folders `.claude`, `.vscode`, `.idea`, `.husky`,
//!   `.devcontainer`, `.github` (all of it), `.cargo`; the files `.gitattributes`, `.gitmodules`,
//!   `.gitconfig`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, `.envrc`, `.npmrc`,
//!   `.yarnrc`, `.yarnrc.yml`, `.pnpmfile.cjs`, `.tool-versions`, the git hook managers' files
//!   `.pre-commit-config.yaml`, `lefthook.yml`, `.lefthook.yml`, and the shell startup files
//!   `.bashrc`, `.bash_profile`, `.bash_login`, `.profile`, `.zshrc`, `.zshenv`, `.zprofile`, `.zlogin`.
//!   `.gitignore` stays editable.
//!
//! Build files and package scripts (`Makefile`, `package.json` scripts, `build.rs`, tests) are **not**
//! covered and cannot be: an `editor` changes what the owner will build and run.
//!
//! Unix and Windows. The operating system calls are in the private module `sys`: on Unix `openat`
//! with `O_NOFOLLOW` relative to folder descriptors; on Windows folder handles that keep the path
//! from changing and `FILE_FLAG_OPEN_REPARSE_POINT`, with Windows' own name rules (alternate data
//! streams, device names, short 8.3 names) on top. `sys` says where Windows is weaker.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod docs;
pub mod error;
pub mod guard;
mod ignores;
mod sys;
mod textdiff;
pub mod tree;
pub mod watch;

pub use docs::{
    AwarenessEntry, ClientKey, Delivery, DocMsg, DocOpened, Docs, DocsConfig, GONE_MESSAGE, SyncReply,
    TEXT_NAME, awareness_entries, awareness_removal, sync_message_update,
};
pub use error::{FilesError, Result};
pub use guard::{
    Located, Roots, SECRET_FILES, SECRET_FOLDERS, SECRET_PAIRS, SECRET_PREFIXES, SECRET_SUFFIXES,
    TOOL_CONFIG_FILES, TOOL_CONFIG_FOLDERS, is_git_name, is_secret_name, is_secret_path, is_tool_config_name,
    is_tool_config_path,
};
pub use ignores::IgnoreOptions;
pub use tree::{Access, FileData, FileTree, MAX_LIST_ENTRIES, is_binary, require};
pub use watch::{FileWatcher, FilesChanged, WatchOptions};
