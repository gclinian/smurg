//! The file operations behind `files.*` / `Files*`: list, read, write, create, rename, delete.
//!
//! [`FileTree`] holds the current [`Roots`] and checks the caller's [`Role`] on every call. The blocking
//! work runs in `tokio::task::spawn_blocking`; the `*_blocking` functions are the same operations for
//! callers that are already off the async runtime.

// `stat` field types differ between platforms (Linux, macOS): the casts are needed elsewhere.
#![allow(clippy::unnecessary_cast)]

use crate::error::{FilesError, Result};
use crate::guard::{
    Located, Roots, check_rel_path, check_secret, check_tool_config, file_type, is_git_name,
    is_secret_components, is_tool_config_path, lstat_at, mtime_ms, tool_config_refusal,
};
use crate::ignores::{IgnoreOptions, chain_for};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use smurg_proto::peer::MAX_FILE_BYTES;
use smurg_proto::types::{Capability, FileEntry, FileKind, FileRef, Role};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// The most entries one `list` returns (also with `recursive`); more is `too_large`.
pub const MAX_LIST_ENTRIES: usize = 20_000;
/// The prefix of this crate's temporary files (atomic writes); listings and the watcher hide them.
pub const TEMP_PREFIX: &str = ".smurg-tmp-";
/// How many bytes binary detection looks at for a NUL byte (as git does).
const BINARY_SNIFF: usize = 8000;

/// A file's content as `read` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileData {
    /// The bytes (at most [`MAX_FILE_BYTES`]).
    pub data: Vec<u8>,
    /// Last change, ms since the epoch: pass it back as `if_modified` to detect a conflicting write.
    pub modified: u64,
    /// Not text: a NUL byte in the first 8000 bytes, or not valid UTF-8 (`FilesReadResult::binary`,
    /// `PeerRes::FileData::binary`).
    pub binary: bool,
}

/// True when the bytes are not text this crate edits (NUL in the first 8000 bytes, or not UTF-8).
pub fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(BINARY_SNIFF)].contains(&0) || std::str::from_utf8(data).is_err()
}

/// Requires a capability of the caller's role (the second line of defence after the daemon's grant
/// check). The machine's owner (the local app) passes [`Role::Agent`].
pub fn require(role: Role, cap: Capability) -> Result<()> {
    if role.allows(cap) {
        Ok(())
    } else {
        Err(FilesError::forbidden(format!(
            "the {role:?} role may not do this (needs {:?})",
            cap.min_role()
        )))
    }
}

/// Who calls: the role, whether the secret rule applies ([`crate::guard::is_secret_name`]) and whether
/// tool configuration is read-only ([`crate::guard::is_tool_config_name`]).
///
/// A [`Role`] converts into an `Access` without either rule (the machine's owner); the daemon uses
/// [`Access::peer`] for every request from another machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    /// The caller's role.
    pub role: Role,
    /// Refuse secrets (`.env` files, keys, credential files, the `.ssh`, `.aws`, `.gnupg`, `.docker`,
    /// `.kube`, `.smurg` folders: [`crate::guard::is_secret_name`]): `forbidden` for a path that names
    /// or resolves into one; hidden in listings.
    pub hide_secrets: bool,
    /// Refuse changes to tool configuration (`.claude`, `.vscode`, `CLAUDE.md`, `.envrc`, ...:
    /// [`crate::guard::is_tool_config_name`]): write, create, rename (either end), delete and document
    /// edits are `forbidden` for a path that names or resolves through one; reading stays allowed.
    pub protect_tool_config: bool,
}

impl Access {
    /// The machine's owner (or a caller neither rule applies to).
    pub fn owner(role: Role) -> Access {
        Access {
            role,
            hide_secrets: false,
            protect_tool_config: false,
        }
    }

    /// Another machine: its member's role, with the secret rule; tool configuration is read-only for
    /// every role below `agent` (an `agent` member may run code here anyway).
    pub fn peer(role: Role) -> Access {
        Access {
            role,
            hide_secrets: true,
            protect_tool_config: role < Role::Agent,
        }
    }

    /// The located place may be changed by this caller (the tool configuration rule).
    fn check_change(&self, named: &str, loc: &Located) -> Result<()> {
        if self.protect_tool_config {
            check_tool_config(named, loc)?;
        }
        Ok(())
    }

    /// Resolves a place to change: the secret rule, then the tool configuration rule on the path as
    /// named (before it is resolved, so a refusal tells nothing about what exists) and on the path it
    /// resolves to.
    fn locate_for_change(&self, roots: &Roots, file: &FileRef, follow_last: bool) -> Result<Located> {
        if self.hide_secrets && crate::guard::is_secret_path(&file.path) {
            return Err(crate::guard::secret_refusal());
        }
        if self.protect_tool_config && is_tool_config_path(&file.path) {
            return Err(tool_config_refusal());
        }
        let loc = locate_as(roots, file, follow_last, self.hide_secrets)?;
        self.check_change(&file.path, &loc)?;
        Ok(loc)
    }

    /// Whether a document at `loc` (named `named`) may be edited by this caller.
    pub(crate) fn may_change(&self, named: &str, loc: &Located) -> bool {
        self.role.allows(Capability::EditFiles) && self.check_change(named, loc).is_ok()
    }
}

impl From<Role> for Access {
    fn from(role: Role) -> Access {
        Access::owner(role)
    }
}

/// The file tree of one workspace on this machine.
pub struct FileTree {
    roots: RwLock<Arc<Roots>>,
    ignore: IgnoreOptions,
}

impl FileTree {
    /// A tree over these roots.
    pub fn new(roots: Roots, ignore: IgnoreOptions) -> Self {
        FileTree {
            roots: RwLock::new(Arc::new(roots)),
            ignore,
        }
    }

    /// The current roots.
    pub fn roots(&self) -> Arc<Roots> {
        match self.roots.read() {
            Ok(r) => r.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    /// Replaces the roots (the worktree list changed).
    pub fn set_roots(&self, roots: Roots) {
        let new = Arc::new(roots);
        match self.roots.write() {
            Ok(mut r) => *r = new,
            Err(p) => *p.into_inner() = new,
        }
    }

    /// The ignore options.
    pub fn ignore_options(&self) -> IgnoreOptions {
        self.ignore
    }

    /// `files.list` / `FilesList` (`viewer`): the entries of a folder, folders first, then by name;
    /// `recursive` lists the whole tree under it in tree order (a folder, then its content). Hides
    /// `.git`, ignored paths, links that lead outside, special files, names that are not UTF-8 and this
    /// crate's temporary files.
    ///
    /// With [`Access::hide_secrets`] the secret names are left out too, and listing a secret folder is
    /// `forbidden`.
    pub async fn list(
        &self,
        access: impl Into<Access>,
        dir: FileRef,
        recursive: bool,
    ) -> Result<Vec<FileEntry>> {
        let access = access.into();
        require(access.role, Capability::ReadFiles)?;
        let roots = self.roots();
        let ignore = self.ignore;
        blocking(move || list_as(&roots, &dir, recursive, ignore, access.hide_secrets)).await
    }

    /// `files.read` / `FilesRead` (`viewer`).
    pub async fn read(&self, access: impl Into<Access>, file: FileRef) -> Result<FileData> {
        let access = access.into();
        require(access.role, Capability::ReadFiles)?;
        let roots = self.roots();
        blocking(move || {
            let loc = locate_as(&roots, &file, true, access.hide_secrets)?;
            read_located(&loc)
        })
        .await
    }

    /// `files.write` / `FilesWrite` (`editor`): atomic (temporary file in the same folder, fsync,
    /// rename, fsync of the folder), keeps the permission bits, creates the file when it does not exist.
    /// With `if_modified`, a file whose `modified` differs (or that is gone) is a `conflict`.
    /// Returns the new `modified`.
    pub async fn write(
        &self,
        access: impl Into<Access>,
        file: FileRef,
        data: Vec<u8>,
        if_modified: Option<u64>,
    ) -> Result<u64> {
        let access = access.into();
        require(access.role, Capability::EditFiles)?;
        let roots = self.roots();
        blocking(move || {
            let loc = access.locate_for_change(&roots, &file, true)?;
            write_located(&loc, &data, if_modified).map(|(m, _)| m)
        })
        .await
    }

    /// `files.create` / `FilesCreate` (`editor`): an empty file, or a folder with `dir`. Never
    /// overwrites (`conflict`); the parent folder must exist.
    pub async fn create(&self, access: impl Into<Access>, file: FileRef, dir: bool) -> Result<()> {
        let access = access.into();
        require(access.role, Capability::EditFiles)?;
        let roots = self.roots();
        blocking(move || {
            access.locate_for_change(&roots, &file, false)?;
            create_blocking(&roots, &file, dir)
        })
        .await
    }

    /// `files.rename` / `FilesRename` (`editor`): within the same root; never overwrites; a link is
    /// renamed itself.
    pub async fn rename(&self, access: impl Into<Access>, from: FileRef, to: String) -> Result<()> {
        let access = access.into();
        require(access.role, Capability::EditFiles)?;
        let roots = self.roots();
        blocking(move || {
            access.locate_for_change(&roots, &from, false)?;
            check_rel_path(&to)?;
            let to_ref = FileRef {
                worktree: from.worktree.clone(),
                path: to.clone(),
            };
            access.locate_for_change(&roots, &to_ref, false)?;
            rename_blocking(&roots, &from, &to)
        })
        .await
    }

    /// `files.delete` / `FilesDelete` (`editor`): a file, a link (itself, never what it points to) or
    /// an empty folder (a folder with content is a `conflict`: the contract has no recursive delete).
    pub async fn delete(&self, access: impl Into<Access>, file: FileRef) -> Result<()> {
        let access = access.into();
        require(access.role, Capability::EditFiles)?;
        let roots = self.roots();
        blocking(move || {
            access.locate_for_change(&roots, &file, false)?;
            delete_blocking(&roots, &file)
        })
        .await
    }
}

/// Resolves a reference; with `hide_secrets` a path that names a secret is refused before it is
/// resolved (so a refusal tells nothing about what exists), and one that resolves into a secret after.
pub(crate) fn locate_as(
    roots: &Roots,
    file: &FileRef,
    follow_last: bool,
    hide_secrets: bool,
) -> Result<Located> {
    if hide_secrets && crate::guard::is_secret_path(&file.path) {
        return Err(crate::guard::secret_refusal());
    }
    let loc = roots.locate(file, follow_last)?;
    if hide_secrets {
        check_secret(&file.path, &loc)?;
    }
    Ok(loc)
}

/// Runs blocking file work off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| FilesError::internal(format!("file task failed: {e}")))?
}

fn is_hidden_name(name: &OsStr) -> bool {
    is_git_name(name) || name.as_bytes().starts_with(TEMP_PREFIX.as_bytes())
}

/// One listed child, before ignore filtering.
struct Child {
    name: String,
    kind: FileKind,
    size: u64,
    modified: u64,
    /// A real folder (not a link to one): `recursive` descends only into these.
    real_dir: bool,
}

fn read_children(dir: &Located, dfd: &OwnedFd, hide_secrets: bool) -> Result<Vec<Child>> {
    let mut out = Vec::new();
    let mut d = rustix::fs::Dir::read_from(dfd).map_err(|e| FilesError::errno(&dir.rel_string(), e))?;
    while let Some(ent) = d.read() {
        let ent = ent.map_err(|e| FilesError::errno(&dir.rel_string(), e))?;
        let raw = ent.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        let os = OsStr::from_bytes(raw);
        if is_hidden_name(os)
            || (hide_secrets
                && is_secret_components(
                    dir.components()
                        .iter()
                        .map(|c| c.as_os_str())
                        .chain(std::iter::once(os)),
                ))
        {
            continue;
        }
        // Names that are not UTF-8 cannot be named in a FileRef: not shown.
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        if name.contains('\\') {
            // Not addressable through the contract's path syntax.
            continue;
        }
        let Ok(Some(st)) = lstat_at(dfd, os) else {
            continue;
        };
        let child = match file_type(&st) {
            FileType::RegularFile => Child {
                name: name.to_string(),
                kind: FileKind::File,
                size: st.st_size as u64,
                modified: mtime_ms(&st),
                real_dir: false,
            },
            FileType::Directory => Child {
                name: name.to_string(),
                kind: FileKind::Dir,
                size: 0,
                modified: mtime_ms(&st),
                real_dir: true,
            },
            FileType::Symlink => match link_target(dir, os, hide_secrets) {
                Some((kind, size, modified)) => Child {
                    name: name.to_string(),
                    kind,
                    size,
                    modified,
                    real_dir: false,
                },
                None => continue,
            },
            _ => continue, // devices, sockets, FIFOs
        };
        out.push(child);
    }
    Ok(out)
}

/// A link in a listing: shown as what it points to when that stays inside the root, is not in `.git`
/// and is a regular file or a folder; otherwise hidden.
fn link_target(dir: &Located, name: &OsStr, hide_secrets: bool) -> Option<(FileKind, u64, u64)> {
    let loc = dir.child(name).ok()?;
    let canon = std::fs::canonicalize(loc.abs_path()).ok()?;
    let rel = canon.strip_prefix(dir.root()).ok()?;
    if rel.components().any(|c| is_git_name(c.as_os_str()))
        || (hide_secrets && is_secret_components(rel.components().map(|c| c.as_os_str())))
    {
        return None;
    }
    let st = rustix::fs::stat(&canon).ok()?;
    match file_type(&st) {
        FileType::RegularFile => Some((FileKind::File, st.st_size as u64, mtime_ms(&st))),
        FileType::Directory => Some((FileKind::Dir, 0, mtime_ms(&st))),
        _ => None,
    }
}

fn sort_children(v: &mut [Child]) {
    v.sort_by(|a, b| {
        let ad = a.kind != FileKind::Dir;
        let bd = b.kind != FileKind::Dir;
        ad.cmp(&bd)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// [`FileTree::list`] without the role check, on the calling thread.
pub fn list_blocking(
    roots: &Roots,
    dir: &FileRef,
    recursive: bool,
    ignore: IgnoreOptions,
) -> Result<Vec<FileEntry>> {
    list_as(roots, dir, recursive, ignore, false)
}

fn list_as(
    roots: &Roots,
    dir: &FileRef,
    recursive: bool,
    ignore: IgnoreOptions,
    hide_secrets: bool,
) -> Result<Vec<FileEntry>> {
    let loc = locate_as(roots, dir, true, hide_secrets)?;
    let mut out = Vec::new();
    list_into(&loc, &dir.path, recursive, ignore, hide_secrets, &mut out)?;
    Ok(out)
}

fn list_into(
    loc: &Located,
    shown: &str,
    recursive: bool,
    ignore: IgnoreOptions,
    hide_secrets: bool,
    out: &mut Vec<FileEntry>,
) -> Result<()> {
    let dfd = loc.dir_fd()?;
    let (chain, dir_ignored) = chain_for(loc, ignore);
    if dir_ignored {
        return Ok(());
    }
    let dir_abs = loc.abs_path();
    let mut kids = read_children(loc, &dfd, hide_secrets)?;
    kids.retain(|c| !chain.ignored(&dir_abs.join(&c.name), c.kind == FileKind::Dir));
    sort_children(&mut kids);
    for c in kids {
        if out.len() >= MAX_LIST_ENTRIES {
            return Err(FilesError::too_large(format!(
                "more than {MAX_LIST_ENTRIES} entries: list a smaller folder"
            )));
        }
        let path = if shown.is_empty() {
            c.name.clone()
        } else {
            format!("{shown}/{}", c.name)
        };
        out.push(FileEntry {
            path: path.clone(),
            kind: c.kind,
            size: c.size,
            modified: c.modified,
        });
        if recursive && c.real_dir {
            let child = loc.child(OsStr::new(&c.name))?;
            list_into(&child, &path, true, ignore, hide_secrets, out)?;
        }
    }
    Ok(())
}

/// Opens the final component of a located file for reading: it must be a regular file (checked with
/// `statat` before and `fstat` after an `O_NOFOLLOW | O_NONBLOCK` open, same inode).
fn open_regular(loc: &Located) -> Result<(std::fs::File, rustix::fs::Stat)> {
    let rel = loc.rel_string();
    let (pfd, name) = loc.parent_fd()?;
    let before =
        lstat_at(&pfd, name)?.ok_or_else(|| FilesError::not_found(format!("{rel:?} does not exist")))?;
    check_regular(&rel, &before)?;
    let fd = rustix::fs::openat(
        &pfd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| match e {
        rustix::io::Errno::LOOP => FilesError::forbidden(format!("{rel:?} became a link")),
        e => FilesError::errno(&rel, e),
    })?;
    let after = rustix::fs::fstat(&fd).map_err(|e| FilesError::errno(&rel, e))?;
    check_regular(&rel, &after)?;
    if after.st_ino != before.st_ino || after.st_dev != before.st_dev {
        return Err(FilesError::conflict(format!(
            "{rel:?} changed while it was opened"
        )));
    }
    Ok((std::fs::File::from(fd), after))
}

fn check_regular(rel: &str, st: &rustix::fs::Stat) -> Result<()> {
    match file_type(st) {
        FileType::RegularFile => Ok(()),
        FileType::Directory => Err(FilesError::bad(format!("{rel:?} is a folder"))),
        FileType::Symlink => Err(FilesError::forbidden(format!("{rel:?} is a link"))),
        _ => Err(FilesError::forbidden(format!("{rel:?} is a special file"))),
    }
}

/// [`FileTree::read`] without the role check, on the calling thread.
pub fn read_blocking(roots: &Roots, file: &FileRef) -> Result<FileData> {
    let loc = roots.locate(file, true)?;
    read_located(&loc)
}

pub(crate) fn read_located(loc: &Located) -> Result<FileData> {
    let (f, st) = open_regular(loc)?;
    if st.st_size as u64 > MAX_FILE_BYTES as u64 {
        return Err(FilesError::too_large(format!(
            "files over {MAX_FILE_BYTES} bytes are not served"
        )));
    }
    let mut data = Vec::with_capacity(st.st_size as usize);
    f.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| FilesError::io(&loc.rel_string(), e))?;
    if data.len() > MAX_FILE_BYTES {
        return Err(FilesError::too_large(format!(
            "files over {MAX_FILE_BYTES} bytes are not served"
        )));
    }
    let binary = is_binary(&data);
    Ok(FileData {
        data,
        modified: mtime_ms(&st),
        binary,
    })
}

/// A file's identity for change detection: (device, inode, size, mtime ns, ctime ns).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i128,
    ctime: i128,
}

pub(crate) fn fingerprint(st: &rustix::fs::Stat) -> Fingerprint {
    Fingerprint {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        size: st.st_size as u64,
        mtime: (st.st_mtime as i128) * 1_000_000_000 + st.st_mtime_nsec as i128,
        ctime: (st.st_ctime as i128) * 1_000_000_000 + st.st_ctime_nsec as i128,
    }
}

/// Stats a located regular file without following a final link; `Ok(None)` when gone.
pub(crate) fn stat_located(loc: &Located) -> Result<Option<rustix::fs::Stat>> {
    let (pfd, name) = loc.parent_fd()?;
    let st = lstat_at(&pfd, name)?;
    if let Some(st) = &st {
        check_regular(&loc.rel_string(), st)?;
    }
    Ok(st)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_name() -> String {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{TEMP_PREFIX}{}-{n}-{t:x}", std::process::id())
}

/// [`FileTree::write`] without the role check, on the calling thread.
pub fn write_blocking(roots: &Roots, file: &FileRef, data: &[u8], if_modified: Option<u64>) -> Result<u64> {
    let loc = roots.locate(file, true)?;
    write_located(&loc, data, if_modified).map(|(m, _)| m)
}

/// Writes atomically; returns the new `modified` and the new file's stat.
pub(crate) fn write_located(
    loc: &Located,
    data: &[u8],
    if_modified: Option<u64>,
) -> Result<(u64, rustix::fs::Stat)> {
    if data.len() > MAX_FILE_BYTES {
        return Err(FilesError::too_large(format!(
            "files over {MAX_FILE_BYTES} bytes are not written"
        )));
    }
    let rel = loc.rel_string();
    let (pfd, name) = loc.parent_fd()?;
    let existing = lstat_at(&pfd, name)?;
    let keep_mode = match &existing {
        Some(st) => {
            check_regular(&rel, st)?;
            if let Some(m) = if_modified
                && mtime_ms(st) != m
            {
                return Err(FilesError::conflict(format!("{rel:?} changed since it was read")));
            }
            Some(Mode::from_bits_truncate(
                (st.st_mode as rustix::fs::RawMode) & 0o7777,
            ))
        }
        None => {
            if if_modified.is_some() {
                return Err(FilesError::conflict(format!(
                    "{rel:?} was removed since it was read"
                )));
            }
            None
        }
    };
    let tmp = temp_name();
    let create_mode = if keep_mode.is_some() {
        Mode::from_bits_truncate(0o600)
    } else {
        Mode::from_bits_truncate(0o666) // the umask applies
    };
    let fd = rustix::fs::openat(
        &pfd,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        create_mode,
    )
    .map_err(|e| FilesError::errno(&rel, e))?;
    let result = (|| -> Result<(u64, rustix::fs::Stat)> {
        if let Some(mode) = keep_mode {
            rustix::fs::fchmod(&fd, mode).map_err(|e| FilesError::errno(&rel, e))?;
        }
        let mut f = std::fs::File::from(fd);
        f.write_all(data).map_err(|e| FilesError::io(&rel, e))?;
        f.sync_all().map_err(|e| FilesError::io(&rel, e))?;
        let written = rustix::fs::fstat(&f).map_err(|e| FilesError::errno(&rel, e))?;
        rustix::fs::renameat(&pfd, tmp.as_str(), &pfd, name).map_err(|e| FilesError::errno(&rel, e))?;
        // Make the rename durable. Some file systems refuse fsync on a folder: not an error here.
        let _ = rustix::fs::fsync(&pfd);
        // The stat after the rename (a rename may change the ctime), when it is still our file.
        let st = match lstat_at(&pfd, name)? {
            Some(st) if st.st_ino == written.st_ino && st.st_dev == written.st_dev => st,
            _ => written,
        };
        Ok((mtime_ms(&st), st))
    })();
    if result.is_err() {
        let _ = rustix::fs::unlinkat(&pfd, tmp.as_str(), AtFlags::empty());
    }
    result
}

/// [`FileTree::create`] without the role check, on the calling thread.
pub fn create_blocking(roots: &Roots, file: &FileRef, dir: bool) -> Result<()> {
    let loc = roots.locate(file, false)?;
    let rel = loc.rel_string();
    let (pfd, name) = loc.parent_fd()?;
    if dir {
        rustix::fs::mkdirat(&pfd, name, Mode::from_bits_truncate(0o777)).map_err(|e| match e {
            rustix::io::Errno::EXIST => FilesError::conflict(format!("{rel:?} exists")),
            e => FilesError::errno(&rel, e),
        })
    } else {
        rustix::fs::openat(
            &pfd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o666),
        )
        .map(drop)
        .map_err(|e| match e {
            rustix::io::Errno::EXIST => FilesError::conflict(format!("{rel:?} exists")),
            e => FilesError::errno(&rel, e),
        })
    }
}

/// [`FileTree::rename`] without the role check, on the calling thread.
pub fn rename_blocking(roots: &Roots, from: &FileRef, to: &str) -> Result<()> {
    check_rel_path(to)?;
    let to_ref = FileRef {
        worktree: from.worktree.clone(),
        path: to.to_string(),
    };
    let a = roots.locate(from, false)?;
    let b = roots.locate(&to_ref, false)?;
    if a.is_root() || b.is_root() {
        return Err(FilesError::bad("the folder itself cannot be renamed"));
    }
    let (afd, aname) = a.parent_fd()?;
    let (bfd, bname) = b.parent_fd()?;
    if lstat_at(&afd, aname)?.is_none() {
        return Err(FilesError::not_found(format!(
            "{:?} does not exist",
            a.rel_string()
        )));
    }
    let rel = a.rel_string();
    let map = |e: rustix::io::Errno| match e {
        rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY => {
            FilesError::conflict(format!("{:?} exists", b.rel_string()))
        }
        rustix::io::Errno::INVAL => FilesError::bad("a folder cannot move into itself"),
        e => FilesError::errno(&rel, e),
    };
    rename_noreplace(&afd, aname, &bfd, bname).map_err(map)
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn rename_noreplace(afd: &OwnedFd, a: &OsStr, bfd: &OwnedFd, b: &OsStr) -> rustix::io::Result<()> {
    match rustix::fs::renameat_with(afd, a, bfd, b, rustix::fs::RenameFlags::NOREPLACE) {
        // File systems without RENAME_NOREPLACE: check, then rename (a small race remains there).
        Err(rustix::io::Errno::INVAL) | Err(rustix::io::Errno::NOSYS) | Err(rustix::io::Errno::NOTSUP) => {
            rename_checked(afd, a, bfd, b)
        }
        r => r,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn rename_noreplace(afd: &OwnedFd, a: &OsStr, bfd: &OwnedFd, b: &OsStr) -> rustix::io::Result<()> {
    rename_checked(afd, a, bfd, b)
}

fn rename_checked(afd: &OwnedFd, a: &OsStr, bfd: &OwnedFd, b: &OsStr) -> rustix::io::Result<()> {
    match rustix::fs::statat(bfd, b, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Err(rustix::io::Errno::EXIST),
        Err(rustix::io::Errno::NOENT) => rustix::fs::renameat(afd, a, bfd, b),
        Err(e) => Err(e),
    }
}

/// [`FileTree::delete`] without the role check, on the calling thread.
pub fn delete_blocking(roots: &Roots, file: &FileRef) -> Result<()> {
    let loc = roots.locate(file, false)?;
    if loc.is_root() {
        return Err(FilesError::bad("the folder itself cannot be deleted"));
    }
    let rel = loc.rel_string();
    let (pfd, name) = loc.parent_fd()?;
    let st = lstat_at(&pfd, name)?.ok_or_else(|| FilesError::not_found(format!("{rel:?} does not exist")))?;
    let flags = if file_type(&st) == FileType::Directory {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    rustix::fs::unlinkat(&pfd, name, flags).map_err(|e| match e {
        rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST => {
            FilesError::conflict(format!("{rel:?} is a folder that is not empty"))
        }
        e => FilesError::errno(&rel, e),
    })
}

#[cfg(test)]
mod race_tests {
    //! A link swapped in between the check (resolution) and the use (open): the use must refuse.
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::AtomicBool;

    fn setup() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        let out = t.path().join("outside");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(root.join("a/secret.txt"), b"inside").unwrap();
        std::fs::write(root.join("f.txt"), b"inside").unwrap();
        std::fs::write(out.join("secret.txt"), b"OUTSIDE").unwrap();
        (t, root, out)
    }

    fn fref(p: &str) -> FileRef {
        FileRef {
            worktree: None,
            path: p.into(),
        }
    }

    #[test]
    fn middle_folder_swapped_for_a_link_after_the_check() {
        let (_t, root, out) = setup();
        let roots = Roots::new(&root).unwrap();
        let loc = roots.locate(&fref("a/secret.txt"), true).unwrap();
        std::fs::rename(root.join("a"), root.join("a_old")).unwrap();
        symlink(&out, root.join("a")).unwrap();
        let e = read_located(&loc).unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{e}");
        let e = write_located(&loc, b"pwned", None).unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{e}");
        assert_eq!(std::fs::read(out.join("secret.txt")).unwrap(), b"OUTSIDE");
        // A fresh resolution refuses too.
        assert!(read_blocking(&roots, &fref("a/secret.txt")).is_err());
    }

    #[test]
    fn final_file_swapped_for_a_link_after_the_check() {
        let (_t, root, out) = setup();
        let roots = Roots::new(&root).unwrap();
        let loc = roots.locate(&fref("f.txt"), true).unwrap();
        std::fs::remove_file(root.join("f.txt")).unwrap();
        symlink(out.join("secret.txt"), root.join("f.txt")).unwrap();
        let e = read_located(&loc).unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{e}");
        let e = write_located(&loc, b"pwned", None).unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{e}");
        assert_eq!(std::fs::read(out.join("secret.txt")).unwrap(), b"OUTSIDE");
    }

    #[test]
    fn root_replaced_after_it_was_added() {
        let (t, root, _out) = setup();
        let roots = Roots::new(&root).unwrap();
        std::fs::rename(&root, t.path().join("moved")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("f.txt"), b"other").unwrap();
        let e = read_blocking(&roots, &fref("f.txt")).unwrap_err();
        assert_eq!(e.code, smurg_proto::ErrorCode::Forbidden, "{e}");
    }

    /// One thread swaps the real folder `a` with a link to the outside as fast as it can; the other
    /// reads and writes `a/secret.txt` through the guard. No call may ever touch the outside file.
    #[test]
    fn swap_race_never_reads_outside() {
        let (_t, root, out) = setup();
        let roots = Roots::new(&root).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let r2 = root.clone();
        let o2 = out.clone();
        let swapper = std::thread::spawn(move || {
            let (a, hold) = (r2.join("a"), r2.join("a_hold"));
            while !s2.load(Ordering::Relaxed) {
                std::fs::rename(&a, &hold).unwrap();
                symlink(&o2, &a).unwrap();
                std::thread::yield_now();
                std::fs::remove_file(&a).unwrap();
                std::fs::rename(&hold, &a).unwrap();
            }
        });
        let mut ok = 0;
        for _ in 0..3000 {
            if let Ok(d) = read_blocking(&roots, &fref("a/secret.txt")) {
                assert_eq!(d.data, b"inside", "read the outside file");
                ok += 1;
            }
            let _ = write_blocking(&roots, &fref("a/secret.txt"), b"inside", None);
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        assert_eq!(std::fs::read(out.join("secret.txt")).unwrap(), b"OUTSIDE");
        assert!(ok > 0, "some reads should succeed");
    }
}
