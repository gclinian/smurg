//! The path guard: [`Roots`] and the resolution of a [`FileRef`] to a place that never leaves its root.
//!
//! Two layers:
//!
//! 1. **Resolution** ([`Roots::resolve`], [`Roots::locate`]): the syntactic check of the contract
//!    ([`smurg_proto::types::validate_rel_path`]) plus this crate's own (length limits, `.git` look-alikes);
//!    then `canonicalize` of the deepest existing ancestor, which must stay under the canonical root and
//!    must not pass through a `.git` component. A symbolic link inside the folder that points inside the
//!    folder is followed; one that points outside, or dangles, is refused (`forbidden`).
//! 2. **Use** (`Located::dir_fd`, `Located::parent_fd`): every file call starts from a file
//!    descriptor of the root (whose device and inode are checked against the ones seen when the root was
//!    added) and walks the canonical components one by one with `openat(O_NOFOLLOW | O_DIRECTORY)`, so a
//!    link swapped in after the check fails with `ELOOP`/`ENOTDIR` instead of being followed. The final
//!    component is then opened or changed relative to its parent's descriptor, again with `O_NOFOLLOW`,
//!    and re-checked with `fstat` (regular file, same inode as the `statat` before).
//!
//! Everything fails closed: any error during resolution or use refuses the operation.

// `stat` field types differ between platforms (Linux, macOS): the casts are needed elsewhere.
#![allow(clippy::unnecessary_cast)]

use crate::error::{FilesError, Result};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawMode};
use smurg_proto::types::FileRef;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// The longest relative path accepted, in bytes.
pub const MAX_PATH_BYTES: usize = 4096;
/// The longest single name accepted, in bytes (the usual `NAME_MAX`).
pub const MAX_NAME_BYTES: usize = 255;

/// One folder files may be served from.
#[derive(Debug, Clone)]
struct Root {
    /// Canonical, absolute.
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl Root {
    fn new(path: &Path) -> Result<Root> {
        let canon = std::fs::canonicalize(path).map_err(|e| FilesError::io("<root>", e))?;
        let st = rustix::fs::stat(&canon).map_err(|e| FilesError::errno("<root>", e))?;
        if FileType::from_raw_mode(st.st_mode as RawMode) != FileType::Directory {
            return Err(FilesError::bad("a root must be a directory"));
        }
        Ok(Root {
            path: canon,
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
        })
    }
}

/// The folders of one workspace on this machine: `None` is the workspace folder, `Some(name)` a worktree.
/// The caller (the daemon) builds it from its worktree list and replaces it when the list changes.
#[derive(Debug, Clone)]
pub struct Roots {
    main: Root,
    worktrees: BTreeMap<String, Root>,
}

impl Roots {
    /// The workspace folder. It must exist and be a directory; it is canonicalized now.
    pub fn new(workspace_folder: impl AsRef<Path>) -> Result<Roots> {
        Ok(Roots {
            main: Root::new(workspace_folder.as_ref())?,
            worktrees: BTreeMap::new(),
        })
    }

    /// Adds (or replaces) a worktree folder under `name` ([`smurg_proto::types::validate_name`]).
    pub fn insert_worktree(&mut self, name: &str, folder: impl AsRef<Path>) -> Result<()> {
        smurg_proto::types::validate_name(name)?;
        self.worktrees
            .insert(name.to_string(), Root::new(folder.as_ref())?);
        Ok(())
    }

    /// Builder form of [`Roots::insert_worktree`].
    pub fn with_worktree(mut self, name: &str, folder: impl AsRef<Path>) -> Result<Roots> {
        self.insert_worktree(name, folder)?;
        Ok(self)
    }

    /// Removes a worktree.
    pub fn remove_worktree(&mut self, name: &str) {
        self.worktrees.remove(name);
    }

    /// The canonical folder of a worktree (`None`: the workspace folder). Unknown names are `not_found`.
    pub fn root(&self, worktree: Option<&str>) -> Result<&Path> {
        Ok(&self.root_entry(worktree)?.path)
    }

    /// The worktree names and their canonical folders, the workspace folder first (as `None`).
    pub fn all(&self) -> Vec<(Option<String>, PathBuf)> {
        let mut v = vec![(None, self.main.path.clone())];
        v.extend(
            self.worktrees
                .iter()
                .map(|(k, r)| (Some(k.clone()), r.path.clone())),
        );
        v
    }

    fn root_entry(&self, worktree: Option<&str>) -> Result<&Root> {
        match worktree {
            None => Ok(&self.main),
            Some(w) => self
                .worktrees
                .get(w)
                .ok_or_else(|| FilesError::not_found(format!("no worktree {w:?}"))),
        }
    }

    /// Resolves a file reference to an absolute path inside its root, following links that stay inside
    /// (see the module docs). The path need not exist (its parent chain is resolved as far as it exists).
    /// This is the check only: file calls in this crate use [`Roots::locate`] and descriptor walks.
    pub fn resolve(&self, file: &FileRef) -> Result<PathBuf> {
        let loc = self.locate(file, true)?;
        Ok(loc.abs_path())
    }

    /// Resolves a file reference. With `follow_last` the final component may be a link (inside the
    /// root) and is resolved; without it the final component is taken literally (for delete, rename,
    /// create: they act on the link itself, never on what it points to).
    pub fn locate(&self, file: &FileRef, follow_last: bool) -> Result<Located> {
        check_ref(file)?;
        let root = self.root_entry(file.worktree.as_deref())?;
        let comps: Vec<&str> = if file.path.is_empty() {
            Vec::new()
        } else {
            file.path.split('/').collect()
        };
        let (dir_part, last) = match (follow_last, comps.split_last()) {
            (false, Some((last, rest))) => (rest, Some(*last)),
            _ => (&comps[..], None),
        };
        let mut rel = resolve_existing(root, dir_part, last.is_some())?;
        if let Some(last) = last {
            rel.push(OsString::from(last));
        }
        Ok(Located {
            root: root.path.clone(),
            dev: root.dev,
            ino: root.ino,
            comps: rel,
        })
    }
}

/// The contract's syntax check plus this crate's limits and `.git` look-alikes.
pub(crate) fn check_ref(file: &FileRef) -> Result<()> {
    file.validate()?;
    check_rel_path(&file.path)
}

/// Syntax of a relative path beyond [`smurg_proto::types::validate_rel_path`].
pub(crate) fn check_rel_path(path: &str) -> Result<()> {
    smurg_proto::types::validate_rel_path(path)?;
    if path.len() > MAX_PATH_BYTES {
        return Err(FilesError::bad("path too long"));
    }
    if path.is_empty() {
        return Ok(());
    }
    for c in path.split('/') {
        if c.len() > MAX_NAME_BYTES {
            return Err(FilesError::bad("name too long"));
        }
        if is_git_name(OsStr::new(c)) {
            return Err(FilesError::forbidden("the .git folder is not served"));
        }
    }
    Ok(())
}

/// True for `.git` and names a case-insensitive or normalizing file system may treat as `.git`:
/// any letter case, trailing dots or spaces (NTFS), Unicode characters HFS+ ignores, and the NTFS
/// short name `git~1`.
pub fn is_git_name(name: &OsStr) -> bool {
    let s = name.to_string_lossy();
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !matches!(c,
                '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{206A}'..='\u{206F}' | '\u{FEFF}')
        })
        .collect();
    let trimmed = cleaned.trim_end_matches(['.', ' ']);
    trimmed.eq_ignore_ascii_case(".git") || trimmed.eq_ignore_ascii_case("git~1")
}

/// A name as a case-insensitive or normalizing file system (or a person reading it) may see it:
/// without the Unicode characters HFS+ ignores and other invisible format characters (soft hyphen,
/// word joiner, bidi isolates), in ASCII lower case. Callers trim trailing dots and spaces (NTFS).
fn folded(name: &OsStr) -> String {
    let s = name.to_string_lossy();
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !matches!(c,
                '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}')
        })
        .collect();
    cleaned.to_ascii_lowercase()
}

/// The folders whose content is never served to another machine (see [`is_secret_name`]).
pub const SECRET_FOLDERS: [&str; 6] = [".ssh", ".aws", ".gnupg", ".smurg", ".docker", ".kube"];

/// The file names never served to another machine (see [`is_secret_name`]), in lower case.
pub const SECRET_FILES: [&str; 6] = [
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".claude.json",
    ".credentials.json",
];

/// The name prefixes of SSH private keys never served to another machine (see [`is_secret_name`]).
pub const SECRET_PREFIXES: [&str; 3] = ["id_rsa", "id_ed25519", "id_ecdsa"];

/// The name endings of key files never served to another machine (see [`is_secret_name`]).
pub const SECRET_SUFFIXES: [&str; 2] = [".pem", ".key"];

/// Two-component paths never served to another machine, at any depth (see [`is_secret_path`]).
pub const SECRET_PAIRS: [(&str, &str); 1] = [(".config", "gh")];

/// True for a name the path guard keeps from other machines when [`crate::Access::hide_secrets`] is
/// on (the daemon turns it on for every peer, never for the machine's owner):
///
/// - `.env` and `.env.*` (any letter case);
/// - the folders [`SECRET_FOLDERS`]: `.ssh`, `.aws`, `.gnupg`, `.smurg`, `.docker`, `.kube`;
/// - the files [`SECRET_FILES`]: `.netrc`, `.git-credentials`, `.npmrc` (it may hold registry tokens),
///   `.pypirc`, `.claude.json`, `.credentials.json` (Claude Code keeps its login in
///   `.claude/.credentials.json`; the name is refused anywhere);
/// - names ending in `.pem` or `.key`, and names starting with `id_rsa`, `id_ed25519`, `id_ecdsa`.
///
/// [`is_secret_path`] adds `.config/gh` (the GitHub CLI's login) at any depth. Look-alikes are folded
/// the way [`is_git_name`] folds them (letter case, trailing dots and spaces, zero-width and bidi
/// characters).
pub fn is_secret_name(name: &OsStr) -> bool {
    let f = folded(name);
    let trimmed = f.trim_end_matches(['.', ' ']);
    trimmed == ".env"
        || f.starts_with(".env.")
        || SECRET_FOLDERS.contains(&trimmed)
        || SECRET_FILES.contains(&trimmed)
        || SECRET_PREFIXES.iter().any(|p| trimmed.starts_with(p))
        || SECRET_SUFFIXES.iter().any(|s| trimmed.ends_with(s))
}

/// True when the components contain a secret name ([`is_secret_name`]) or a secret pair
/// ([`SECRET_PAIRS`]: `.config` followed by `gh`).
pub(crate) fn is_secret_components<'a>(comps: impl IntoIterator<Item = &'a OsStr>) -> bool {
    let mut prev: Option<String> = None;
    for c in comps {
        if is_secret_name(c) {
            return true;
        }
        let f = folded(c);
        let f = f.trim_end_matches(['.', ' ']).to_string();
        if let Some(p) = &prev
            && SECRET_PAIRS.iter().any(|(a, b)| p == a && f == *b)
        {
            return true;
        }
        prev = Some(f);
    }
    false
}

/// True when a relative `/`-separated path names a secret ([`is_secret_name`], [`SECRET_PAIRS`]).
pub fn is_secret_path(path: &str) -> bool {
    !path.is_empty() && is_secret_components(path.split('/').map(OsStr::new))
}

/// Refuses (`forbidden`) a path the caller may not see because of the secret rule: the path as the
/// caller named it, or where it resolved to.
pub(crate) fn check_secret(named: &str, loc: &Located) -> Result<()> {
    if is_secret_path(named) || is_secret_components(loc.comps.iter().map(|c| c.as_os_str())) {
        return Err(secret_refusal());
    }
    Ok(())
}

/// The refusal of the secret rule.
pub(crate) fn secret_refusal() -> FilesError {
    FilesError::forbidden(
        "this file is not shared with other machines (secrets: .env files, keys, tokens and \
         credential files, the .ssh, .aws, .gnupg, .docker, .kube and .smurg folders)",
    )
}

/// The folders whose content configures tools that run code as the machine's owner (see
/// [`is_tool_config_name`]). All of `.github` is in it, not only `.github/workflows`: actions,
/// `dependabot.yml`, Copilot instructions (`copilot-instructions.md`) and the `CODEOWNERS` rules all
/// steer tools or agents, and a narrower rule would have to follow every new place GitHub reads.
pub const TOOL_CONFIG_FOLDERS: [&str; 7] = [
    ".claude",
    ".vscode",
    ".idea",
    ".husky",
    ".devcontainer",
    ".github",
    ".cargo",
];

/// The file names that configure tools or shells that run code as the machine's owner, in lower
/// case (see [`is_tool_config_name`]). `.gitignore` is not in it: it runs nothing. The git hook
/// managers' files (`.pre-commit-config.yaml`, `lefthook.yml`, `.lefthook.yml`) are: they name commands
/// git runs at each commit.
pub const TOOL_CONFIG_FILES: [&str; 25] = [
    ".gitattributes",
    ".gitmodules",
    ".gitconfig",
    "claude.md",
    "claude.local.md",
    "agents.md",
    ".mcp.json",
    ".envrc",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".pnpmfile.cjs",
    ".tool-versions",
    ".bashrc",
    ".zshrc",
    ".zshenv",
    ".zlogin",
    ".profile",
    ".bash_profile",
    ".bash_login",
    ".zprofile",
    ".claude.json",
    ".pre-commit-config.yaml",
    "lefthook.yml",
    ".lefthook.yml",
];

/// True for a name that holds tool configuration: a folder of [`TOOL_CONFIG_FOLDERS`] (`.claude`,
/// `.vscode`, `.idea`, `.husky`, `.devcontainer`, `.github`, `.cargo`) or a file of
/// [`TOOL_CONFIG_FILES`], folded the way [`is_git_name`] folds names. With
/// [`crate::Access::protect_tool_config`] (every peer below the `agent` role) a path that names or
/// resolves through one may be read but not written, created, renamed (either end), deleted or edited
/// as a document: changing them would let an `editor` run code as the owner (a Claude Code hook, a
/// VS Code task, a git filter, a git hook manager's commands, a shell startup file).
///
/// This does not cover build files and package scripts (`Makefile`, `package.json`, `build.rs`,
/// `Cargo.toml`, test files): they run when the owner builds or tests, and no list can tell them from
/// ordinary source. The `editor` role means "may change what the owner will build and run".
pub fn is_tool_config_name(name: &OsStr) -> bool {
    let f = folded(name);
    let trimmed = f.trim_end_matches(['.', ' ']);
    TOOL_CONFIG_FOLDERS.contains(&trimmed) || TOOL_CONFIG_FILES.contains(&trimmed)
}

/// True when any component of a relative `/`-separated path holds tool configuration
/// ([`is_tool_config_name`]).
pub fn is_tool_config_path(path: &str) -> bool {
    !path.is_empty() && path.split('/').any(|c| is_tool_config_name(OsStr::new(c)))
}

/// Refuses (`forbidden`) a change to tool configuration: the path as the caller named it, or where
/// it resolved to.
pub(crate) fn check_tool_config(named: &str, loc: &Located) -> Result<()> {
    if is_tool_config_path(named) || loc.comps.iter().any(|c| is_tool_config_name(c)) {
        return Err(tool_config_refusal());
    }
    Ok(())
}

/// The refusal of the tool configuration rule.
pub(crate) fn tool_config_refusal() -> FilesError {
    FilesError::forbidden(
        "this path holds tool configuration: only the owner or a member with the agent role can change it",
    )
}

/// Canonicalizes `root/dir_part` as far as it exists and returns the canonical components relative to
/// the root. Parts that do not exist yet are appended literally (they are syntactically checked) unless
/// `must_exist`.
fn resolve_existing(root: &Root, dir_part: &[&str], must_exist: bool) -> Result<Vec<OsString>> {
    let mut existing = dir_part.len();
    let canon = loop {
        let mut p = root.path.clone();
        p.extend(&dir_part[..existing]);
        match std::fs::canonicalize(&p) {
            Ok(c) => break c,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(rustix::io::Errno::NOTDIR.raw_os_error()) =>
            {
                // ENOTDIR also means "this prefix is not a folder": treat it as missing so the
                // operation reports `not_found` (or the parent check below refuses it).
                if existing == 0 {
                    return Err(FilesError::not_found("the folder is gone"));
                }
                // A link here that dangles (canonicalize fails, lstat succeeds) is refused.
                if std::fs::symlink_metadata(&p).is_ok() {
                    return Err(FilesError::forbidden(format!(
                        "{:?} is a link that does not resolve inside the folder",
                        dir_part[..existing].join("/")
                    )));
                }
                existing -= 1;
            }
            Err(e) => return Err(FilesError::io(&dir_part[..existing].join("/"), e)),
        }
    };
    if must_exist && existing < dir_part.len() {
        return Err(FilesError::not_found(format!(
            "{:?} does not exist",
            dir_part.join("/")
        )));
    }
    let rel = canon
        .strip_prefix(&root.path)
        .map_err(|_| FilesError::forbidden("the path leads outside the folder"))?;
    let mut out = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(n) => {
                if is_git_name(n) {
                    return Err(FilesError::forbidden("the path leads into a .git folder"));
                }
                out.push(n.to_os_string());
            }
            _ => return Err(FilesError::forbidden("the path leads outside the folder")),
        }
    }
    for c in &dir_part[existing..] {
        out.push(OsString::from(c));
    }
    Ok(out)
}

/// A resolved place: the canonical root and the components below it (canonical where they exist).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Located {
    root: PathBuf,
    dev: u64,
    ino: u64,
    comps: Vec<OsString>,
}

impl Located {
    /// The canonical root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The components below the root.
    pub fn components(&self) -> &[OsString] {
        &self.comps
    }

    /// The absolute path (for messages to the owner and for matching; file calls use descriptors).
    pub fn abs_path(&self) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(&self.comps);
        p
    }

    /// The relative path, `/`-separated (lossy for names that are not UTF-8).
    pub fn rel_string(&self) -> String {
        self.comps
            .iter()
            .map(|c| c.to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// True for the root itself.
    pub fn is_root(&self) -> bool {
        self.comps.is_empty()
    }

    /// The final name (`None` for the root).
    pub fn name(&self) -> Option<&OsStr> {
        self.comps.last().map(|c| c.as_os_str())
    }

    /// A located child of this place (the name is checked).
    pub(crate) fn child(&self, name: &OsStr) -> Result<Located> {
        if name.as_bytes().contains(&b'/') || name == ".." || name == "." || is_git_name(name) {
            return Err(FilesError::forbidden("bad name"));
        }
        let mut l = self.clone();
        l.comps.push(name.to_os_string());
        Ok(l)
    }

    /// A descriptor of the root, checked to be the folder seen when it was added.
    pub(crate) fn root_fd(&self) -> Result<OwnedFd> {
        let fd = rustix::fs::open(
            &self.root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| FilesError::errno("<root>", e))?;
        let st = rustix::fs::fstat(&fd).map_err(|e| FilesError::errno("<root>", e))?;
        if st.st_dev as u64 != self.dev || st.st_ino as u64 != self.ino {
            return Err(FilesError::forbidden("the folder was replaced; add it again"));
        }
        Ok(fd)
    }

    /// Walks `comps` from the root with `O_NOFOLLOW | O_DIRECTORY` on every step.
    fn walk(&self, comps: &[OsString]) -> Result<OwnedFd> {
        let mut fd = self.root_fd()?;
        for (i, c) in comps.iter().enumerate() {
            fd = rustix::fs::openat(
                &fd,
                c.as_os_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| {
                let what = rel_of(&comps[..=i]);
                match e {
                    // A link (ELOOP) or a non-folder (ENOTDIR, also what O_NOFOLLOW|O_DIRECTORY gives
                    // for a link on some systems) where a folder was resolved: the tree changed under us.
                    rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
                        FilesError::forbidden(format!("{what:?} is not a folder any more"))
                    }
                    e => FilesError::errno(&what, e),
                }
            })?;
        }
        Ok(fd)
    }

    /// A descriptor of this place as a folder.
    pub(crate) fn dir_fd(&self) -> Result<OwnedFd> {
        self.walk(&self.comps)
    }

    /// A descriptor of the parent folder and the final name. The root has no parent (`bad_request`).
    pub(crate) fn parent_fd(&self) -> Result<(OwnedFd, &OsStr)> {
        let Some((last, parent)) = self.comps.split_last() else {
            return Err(FilesError::bad("not allowed on the folder itself"));
        };
        Ok((self.walk(parent)?, last.as_os_str()))
    }
}

fn rel_of(comps: &[OsString]) -> String {
    comps
        .iter()
        .map(|c| c.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// `statat` without following a final link; `Ok(None)` when it does not exist.
pub(crate) fn lstat_at(dir: &OwnedFd, name: &OsStr) -> Result<Option<rustix::fs::Stat>> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(st)),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(FilesError::errno(&name.to_string_lossy(), e)),
    }
}

/// The file type of a `Stat`.
pub(crate) fn file_type(st: &rustix::fs::Stat) -> FileType {
    FileType::from_raw_mode(st.st_mode as RawMode)
}

/// Last change of a `Stat` in ms since the epoch.
pub(crate) fn mtime_ms(st: &rustix::fs::Stat) -> u64 {
    let s = st.st_mtime as i64;
    let ns = st.st_mtime_nsec as i64;
    (s.saturating_mul(1000).saturating_add(ns / 1_000_000)).max(0) as u64
}
