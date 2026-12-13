//! The path guard: [`Roots`] and the resolution of a [`FileRef`] to a place that never leaves its root.
//!
//! Two layers:
//!
//! 1. **Resolution** ([`Roots::resolve`], [`Roots::locate`]): the syntactic check of the contract
//!    ([`smurg_proto::types::validate_rel_path`]) plus this crate's own (length limits, `.git` look-alikes);
//!    then `canonicalize` of the deepest existing ancestor, which must stay under the canonical root and
//!    must not pass through a `.git` component. A symbolic link inside the folder that points inside the
//!    folder is followed; one that points outside, or dangles, is refused (`forbidden`).
//! 2. **Use** (`Located::dir`, `Located::parent_dir`): every file call starts from a handle of the
//!    root (whose identity is checked against the one seen when the root was added) and walks the
//!    canonical components one by one without following a link (Unix: `openat(O_NOFOLLOW |
//!    O_DIRECTORY)`; Windows: `FILE_FLAG_OPEN_REPARSE_POINT` and every folder on the way kept open
//!    without `FILE_SHARE_DELETE`, see `sys`), so a link swapped in after the check is refused instead
//!    of being followed. The final component is then opened or changed relative to its parent folder,
//!    again without following a link, and re-checked on the open handle (regular file, same identity
//!    as the stat before).
//!
//! On Windows a request's names follow Windows' rules too (no `:` for alternate data streams, no
//! device names, no dot or space at the end), and an existing final name that the folder does not
//! list under that name (a short 8.3 alias such as `ENV~1` for `.env`) is refused.
//!
//! Everything fails closed: any error during resolution or use refuses the operation.

use crate::error::{FilesError, Result};
use crate::sys::{self, Dir, FileId, Meta};
use smurg_proto::types::FileRef;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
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
    /// The folder's identity when it was added.
    id: FileId,
}

impl Root {
    fn new(path: &Path) -> Result<Root> {
        let canon = std::fs::canonicalize(path).map_err(|e| FilesError::io("<root>", e))?;
        let st = sys::stat(&canon).map_err(|e| FilesError::io("<root>", e))?;
        match st.kind {
            sys::Kind::Dir => {}
            // Only on Windows: a reparse point that does not redirect (a cloud placeholder).
            sys::Kind::Link => {
                return Err(FilesError::bad(
                    "a root must be a directory, not a reparse point (such as a cloud placeholder)",
                ));
            }
            _ => return Err(FilesError::bad("a root must be a directory")),
        }
        Ok(Root {
            path: canon,
            id: st.id,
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
    /// On Windows it is in the verbatim form `std::fs::canonicalize` gives (`\\?\C:\...`), not the
    /// spelling the caller passed in; compare it with a canonicalized path.
    pub fn root(&self, worktree: Option<&str>) -> Result<&Path> {
        Ok(&self.root_entry(worktree)?.path)
    }

    /// The worktree names and their canonical folders, the workspace folder first (as `None`). On
    /// Windows in the verbatim form, as [`Roots::root`].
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
    /// On Windows the path is in the verbatim form, as [`Roots::root`].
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
            #[cfg(windows)]
            refuse_alias(root, &rel, last)?;
            rel.push(OsString::from(last));
        }
        Ok(Located {
            root: root.path.clone(),
            id: root.id,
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
        sys::check_name(c).map_err(FilesError::bad)?;
    }
    Ok(())
}

/// Windows: refuses a final name taken literally (delete, rename, create) that exists but is not how
/// the folder lists it: a short 8.3 alias (`ENV~1` for `.env`, `CLAUDE~1.MD` for `CLAUDE.md`). Every
/// other existing component was replaced by its long name when it was canonicalized.
#[cfg(windows)]
fn refuse_alias(root: &Root, rel: &[OsString], last: &str) -> Result<()> {
    let mut parent = root.path.clone();
    parent.extend(rel);
    match sys::is_listed_name(&parent, last) {
        Ok(true) => Ok(()),
        Ok(false) => Err(FilesError::bad(format!(
            "{last:?} is a short (8.3) name or another alias: use the name the folder lists"
        ))),
        Err(e) => Err(FilesError::io(last, e)),
    }
}

/// The part of a name before an alternate data stream on Windows (`.env:x`, `.git::$INDEX_ALLOCATION`
/// name `.env` and `.git` there); the whole name elsewhere, where `:` is an ordinary character.
fn without_stream(s: &str) -> &str {
    if cfg!(windows) {
        s.split(':').next().unwrap_or(s)
    } else {
        s
    }
}

/// True for `.git` and names a case-insensitive or normalizing file system may treat as `.git`:
/// any letter case, trailing dots or spaces (NTFS), Unicode characters HFS+ ignores, and the NTFS
/// short name `git~1`.
pub fn is_git_name(name: &OsStr) -> bool {
    let s = name.to_string_lossy();
    let cleaned: String = without_stream(&s)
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
/// On Windows an alternate data stream's part (`:x`) is cut off first.
fn folded(name: &OsStr) -> String {
    let s = name.to_string_lossy();
    let cleaned: String = without_stream(&s)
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
            Err(e) if e.kind() == io::ErrorKind::NotFound || sys::is_not_dir(&e) => {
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
    id: FileId,
    comps: Vec<OsString>,
}

impl Located {
    /// The canonical root (on Windows in the verbatim form, as [`Roots::root`]).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The components below the root.
    pub fn components(&self) -> &[OsString] {
        &self.comps
    }

    /// The absolute path (for messages to the owner and for matching; file calls use descriptors). On
    /// Windows in the verbatim form, as [`Roots::root`].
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
        if sys::has_separator(name) || name == ".." || name == "." || is_git_name(name) {
            return Err(FilesError::forbidden("bad name"));
        }
        let mut l = self.clone();
        l.comps.push(name.to_os_string());
        Ok(l)
    }

    /// A handle of the root, checked to be the folder seen when it was added.
    pub(crate) fn root_dir(&self) -> Result<Dir> {
        let dir = sys::open_root(&self.root).map_err(|e| FilesError::io("<root>", e))?;
        let st = dir.meta().map_err(|e| FilesError::io("<root>", e))?;
        if st.id != self.id {
            return Err(FilesError::forbidden("the folder was replaced; add it again"));
        }
        Ok(dir)
    }

    /// Walks `comps` from the root without following a link on any step.
    fn walk(&self, comps: &[OsString]) -> Result<Dir> {
        let mut dir = self.root_dir()?;
        for (i, c) in comps.iter().enumerate() {
            dir = dir.open_dir(c.as_os_str()).map_err(|e| {
                let what = rel_of(&comps[..=i]);
                // A link (ELOOP; on Windows any reparse point) or a non-folder (ENOTDIR, also what
                // O_NOFOLLOW|O_DIRECTORY gives for a link on some systems) where a folder was
                // resolved: the tree changed under us.
                if sys::is_link_error(&e) || sys::is_not_dir(&e) {
                    FilesError::forbidden(format!("{what:?} is not a folder any more"))
                } else {
                    FilesError::io(&what, e)
                }
            })?;
        }
        Ok(dir)
    }

    /// A handle of this place as a folder.
    pub(crate) fn dir(&self) -> Result<Dir> {
        self.walk(&self.comps)
    }

    /// A handle of the parent folder and the final name. The root has no parent (`bad_request`).
    pub(crate) fn parent_dir(&self) -> Result<(Dir, &OsStr)> {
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

/// The metadata of `name` in `dir` without following a final link; `Ok(None)` when it does not exist.
pub(crate) fn lstat_at(dir: &Dir, name: &OsStr) -> Result<Option<Meta>> {
    dir.stat_at(name)
        .map_err(|e| FilesError::io(&name.to_string_lossy(), e))
}
