//! Windows: folder handles that pin the path, and `FILE_FLAG_OPEN_REPARSE_POINT` on every open.
//!
//! The standard library has no call that opens a name relative to a folder handle on Windows, so
//! every call here names a full path: the path of an open [`Dir`] plus one name. What makes that
//! nearly as safe as the Unix `*at` calls, and where it falls short:
//!
//! - **The folders on the way stay where they are.** A [`Dir`] keeps a handle of its folder and of
//!   every folder above it up to the root, each opened without `FILE_SHARE_DELETE`. Renaming, moving
//!   or deleting a folder needs a handle with `DELETE` access to it, which Windows refuses while ours
//!   is open; so no folder on the way can be renamed, moved or deleted while we hold it.
//! - **A held folder that becomes a link is noticed.** A held handle does not stop one thing: another
//!   program can turn an *empty* folder into a junction or mount point in place (setting a reparse
//!   point needs only write access to the folder's data or attributes, and sharing modes do not cover
//!   attributes). A folder that contains a folder we hold is not empty, so this can only happen to the
//!   deepest folder we hold. Every call that names a path through held folders therefore checks the
//!   handles it already holds, before the call and again after it, and refuses with the link error
//!   when one of them has become a reparse point. Opening the folders without `FILE_SHARE_WRITE`
//!   would not help: it does not cover attribute access, and Windows opens the target folder of every
//!   rename with write access, so our own atomic writes (and other programs' moves into the folder)
//!   would fail.
//! - **What is left.** A program running as the same account that makes the folder a junction just
//!   before one of our calls opens the path, and turns it back into a folder before our check after
//!   the call, makes that one call act on the junction's target: a read returns that file, a write or
//!   create can leave a file there. It has to make both changes in the short time between our check
//!   before and our check after one call. The Unix code has no such gap.
//! - **No link is followed.** Every open uses `FILE_FLAG_OPEN_REPARSE_POINT`, which opens a reparse
//!   point itself instead of what it points to, and the handle's attributes are checked: an entry with
//!   `FILE_ATTRIBUTE_REPARSE_POINT` counts as a link, whatever its kind (a symbolic link, a junction, a
//!   mount point, an app execution alias, a cloud placeholder of OneDrive and the like, a
//!   deduplicated file). Such an entry is never walked through and never read or written; a
//!   folder or file inside a synced cloud folder is therefore not served. A workspace inside a folder
//!   that OneDrive (or another cloud sync program) keeps in sync may not work.
//! - **Identity** is the volume serial number and the 64-bit file index of
//!   `GetFileInformationByHandle` (through the `winapi-util` crate; this crate has no `unsafe` code).
//!   On ReFS a file id has 128 bits and the 64-bit index may not be unique; the root check and the
//!   "same file before and after the open" check are weaker there.
//!
//! What is different from Unix, and why:
//!
//! - A folder this crate is walking cannot be renamed or deleted by another program for the few
//!   milliseconds the call takes (the program gets "in use"). The other way round, a folder another
//!   program holds open with `DELETE` access cannot be walked: the call fails with `conflict`.
//! - There are no permission bits. An atomic write copies the attributes `hidden`, `system`,
//!   `archive` and `not content indexed` to the new file; a read-only file cannot be replaced (the
//!   write is `forbidden`) and cannot be deleted.
//! - Replacing a file with the atomic rename fails while another program has the file open without
//!   `FILE_SHARE_DELETE` (most editors close a file after reading it; some programs keep it open and
//!   locked): the write fails with `forbidden` or `conflict`, the temporary file is removed and the
//!   old content stays.
//! - A rename that must not replace checks first and then renames: a file another program creates at
//!   the new name in between can be replaced (the Unix code has the same gap on file systems without
//!   `RENAME_NOREPLACE`). A folder is never replaced.
//! - Folder metadata is not flushed after a rename (NTFS journals it; `FlushFileBuffers` on a folder
//!   needs write access to it).
//! - The fingerprint has no change time, and a last write time may be as coarse as one clock tick
//!   (about 16 ms on NTFS, 2 s on FAT): see [`Meta::recently_written`](super::Meta::recently_written).

use super::{FileId, Fingerprint, Kind, Meta};
use smurg_proto::ErrorCode;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// The Windows constants this file uses (from the Windows SDK headers).
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_SHARE_DELETE: u32 = 0x4;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_NOT_CONTENT_INDEXED: u32 = 0x2000;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;
const ERROR_INVALID_NAME: i32 = 123;
const ERROR_FILENAME_EXCED_RANGE: i32 = 206;
const ERROR_DIRECTORY: i32 = 267;
const ERROR_CANT_ACCESS_FILE: i32 = 1920;
const ERROR_CANT_RESOLVE_FILENAME: i32 = 1921;

/// The attributes an atomic write copies from the file it replaces.
const KEEP_ATTRIBUTES: u32 = FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

/// 100 ns intervals between 1601-01-01 (the Windows epoch) and 1970-01-01.
const EPOCH_DIFFERENCE_TICKS: u64 = 116_444_736_000_000_000;

/// How long after its last write a file's fingerprint is not trusted (see
/// [`Meta::recently_written`](super::Meta::recently_written)). FAT keeps the last write time in steps
/// of 2 s.
const COARSE_TIME_MS: u64 = 2_000;

/// An open folder: its handle, its path, and (through `parent`) the handles of every folder above it
/// up to the root. None of them shares `DELETE`, so none can be renamed, moved or deleted while the
/// value lives; [`Dir::guarded`] notices one that became a reparse point.
#[derive(Debug, Clone)]
pub(crate) struct Dir(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    file: File,
    path: PathBuf,
    parent: Option<Dir>,
}

impl Dir {
    fn path(&self) -> &Path {
        &self.0.path
    }

    fn child(&self, name: &OsStr) -> PathBuf {
        self.0.path.join(name)
    }

    /// Checks on the handles already open (`GetFileInformationByHandle` reports the current
    /// attributes) that this folder and every folder above it is still a folder and no reparse point.
    fn check_held(&self) -> io::Result<()> {
        let mut next = Some(self);
        while let Some(d) = next {
            if meta_of(&d.0.file)?.kind != Kind::Dir {
                return Err(link_error());
            }
            next = d.0.parent.as_ref();
        }
        Ok(())
    }

    /// Runs one call that names a path through this folder, with [`Dir::check_held`] before and after
    /// it. A folder that became a reparse point during the call turns any result into the link error
    /// (what the call did through it is not undone: see the module docs).
    fn guarded<T>(&self, call: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.check_held()?;
        let result = call();
        self.check_held()?;
        result
    }
}

/// The error of an entry that is a reparse point where none may be (the Unix `ELOOP`).
#[derive(Debug)]
struct LinkRefused;

impl fmt::Display for LinkRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a link, junction or other reparse point")
    }
}

impl std::error::Error for LinkRefused {}

fn link_error() -> io::Error {
    io::Error::other(LinkRefused)
}

fn ticks_to_unix_ms(ticks: u64) -> u64 {
    ticks.saturating_sub(EPOCH_DIFFERENCE_TICKS) / 10_000
}

/// The kind of an entry from its attributes: any reparse point counts as a link.
fn kind_of(attrs: u32) -> Kind {
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Kind::Link
    } else if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Dir
    } else {
        Kind::File
    }
}

/// The metadata of an open handle (`GetFileInformationByHandle`).
fn meta_of(f: &File) -> io::Result<Meta> {
    let i = winapi_util::file::information(f)?;
    let attrs = i.file_attributes() as u32;
    let kind = kind_of(attrs);
    let id = FileId {
        dev: i.volume_serial_number(),
        ino: i.file_index(),
    };
    let written = i.last_write_time().unwrap_or(0);
    let created = i.creation_time().unwrap_or(0);
    Ok(Meta {
        kind,
        size: i.file_size(),
        mtime_ms: ticks_to_unix_ms(written),
        id,
        keep: attrs & KEEP_ATTRIBUTES,
        dir_attr: attrs & FILE_ATTRIBUTE_DIRECTORY != 0,
        fp: Fingerprint {
            id,
            size: i.file_size(),
            mtime: i128::from(written),
            ctime: i128::from(created),
        },
    })
}

/// Opens a folder by its full path without following a final reparse point and without sharing
/// `DELETE` (the folder cannot be renamed or removed while the handle is open).
fn open_dir_path(path: &Path) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    match meta_of(&f)?.kind {
        Kind::Dir => Ok(f),
        Kind::Link => Err(link_error()),
        _ => Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder")),
    }
}

/// Opens a root folder by its path. A root that became a reparse point is refused here; one that
/// was replaced by another folder is caught by the caller's identity check.
pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
    let file = open_dir_path(path)?;
    Ok(Dir(Arc::new(Inner {
        file,
        path: path.to_path_buf(),
        parent: None,
    })))
}

/// The metadata of a path, following name-surrogate reparse points (symbolic links, junctions) as
/// `stat` follows links. A reparse point that does not redirect (a cloud placeholder) still reports
/// [`Kind::Link`].
pub(crate) fn stat(path: &Path) -> io::Result<Meta> {
    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    meta_of(&f)
}

/// The metadata of an open file.
pub(crate) fn fstat(f: &File) -> io::Result<Meta> {
    meta_of(f)
}

impl Dir {
    /// The folder's own metadata.
    pub(crate) fn meta(&self) -> io::Result<Meta> {
        meta_of(&self.0.file)
    }

    /// Opens the child folder `name`: a reparse point fails with the link error, a file with
    /// `NotADirectory`. The new value keeps this one (and so every folder above) open.
    pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Dir> {
        let path = self.child(name);
        let file = self.guarded(|| open_dir_path(&path))?;
        Ok(Dir(Arc::new(Inner {
            file,
            path,
            parent: Some(self.clone()),
        })))
    }

    /// The metadata of the entry `name` itself (a reparse point is not followed); `Ok(None)` when it
    /// does not exist. It opens the entry for its attributes only, which other programs' sharing
    /// modes never refuse.
    pub(crate) fn stat_at(&self, name: &OsStr) -> io::Result<Option<Meta>> {
        self.guarded(|| {
            let opened = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.child(name));
            match opened {
                Ok(f) => meta_of(&f).map(Some),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    /// Opens the file `name` for reading; a reparse point is opened itself (the caller checks the
    /// handle's kind and refuses it).
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<File> {
        self.guarded(|| {
            OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.child(name))
        })
    }

    /// Creates the new file `name` for writing; fails when anything (also a link) has that name.
    /// `keep` are the attributes of the file it will replace. When the check after the open fails,
    /// the handle is dropped before anything is written to it (an empty file may be left behind).
    pub(crate) fn create_new(&self, name: &OsStr, keep: Option<u32>) -> io::Result<File> {
        self.guarded(|| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .attributes(keep.unwrap_or(0) & KEEP_ATTRIBUTES)
                .open(self.child(name))
        })
    }

    /// Creates the folder `name`.
    pub(crate) fn mkdir(&self, name: &OsStr) -> io::Result<()> {
        self.guarded(|| std::fs::create_dir(self.child(name)))
    }

    /// Renames `from` in this folder to `to` in `to_dir`, replacing a file there. The standard
    /// library renames a reparse point itself, never its target.
    pub(crate) fn rename(&self, from: &OsStr, to_dir: &Dir, to: &OsStr) -> io::Result<()> {
        self.guarded(|| to_dir.guarded(|| std::fs::rename(self.child(from), to_dir.child(to))))
    }

    /// Renames without replacing: `AlreadyExists` when `to` exists. Check, then rename (see the module
    /// docs for the gap between the two).
    pub(crate) fn rename_noreplace(&self, from: &OsStr, to_dir: &Dir, to: &OsStr) -> io::Result<()> {
        let target = to_dir.child(to);
        self.guarded(|| {
            to_dir.guarded(|| match std::fs::symlink_metadata(&target) {
                Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(self.child(from), &target),
                Err(e) => Err(e),
            })
        })
    }

    /// Removes the entry `name` itself: a link or junction is removed, never what it points to. An
    /// entry with the folder attribute (a folder, or a link or junction to one) is removed as a folder
    /// (a real folder must be empty).
    pub(crate) fn remove(&self, name: &OsStr, meta: &Meta) -> io::Result<()> {
        self.guarded(|| {
            if meta.dir_attr {
                std::fs::remove_dir(self.child(name))
            } else {
                std::fs::remove_file(self.child(name))
            }
        })
    }

    /// Removes the file `name` (a temporary file after a failed write).
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        self.guarded(|| std::fs::remove_file(self.child(name)))
    }

    /// Nothing to do on Windows (see the module docs).
    pub(crate) fn sync(&self) {}

    /// The names in this folder (the standard library leaves out `.` and `..`), each with the metadata
    /// the listing itself carries (no file is opened for it; its identity is not known and left zero).
    /// Windows lists the long names, never the short 8.3 aliases.
    pub(crate) fn entries(&self) -> io::Result<Vec<(OsString, Option<Meta>)>> {
        self.guarded(|| {
            std::fs::read_dir(self.path())?
                .map(|e| e.map(|e| (e.file_name(), e.metadata().ok().map(|m| meta_of_listing(&m)))))
                .collect()
        })
    }
}

/// The metadata of a listing entry (from the folder's listing, without opening the entry).
fn meta_of_listing(m: &std::fs::Metadata) -> Meta {
    let attrs = m.file_attributes();
    let id = FileId { dev: 0, ino: 0 };
    let written = m.last_write_time();
    Meta {
        kind: kind_of(attrs),
        size: m.file_size(),
        mtime_ms: ticks_to_unix_ms(written),
        id,
        keep: attrs & KEEP_ATTRIBUTES,
        dir_attr: attrs & FILE_ATTRIBUTE_DIRECTORY != 0,
        fp: Fingerprint {
            id,
            size: m.file_size(),
            mtime: i128::from(written),
            ctime: i128::from(m.creation_time()),
        },
    }
}

/// A path as people write it: `C:\x` for `\\?\C:\x` and `\\server\share` for
/// `\\?\UNC\server\share` (the verbatim form `canonicalize` gives). For messages only; the
/// crate keeps the verbatim form inside (Windows then takes every name literally).
pub(crate) fn user_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p.to_path_buf(),
    }
}

/// True when a file written `mtime_ms` was written less than 2 s from now (either way, for clocks that
/// disagree). Its fingerprint may then hide a change: a second write of the same size inside the same
/// tick of the file system's clock keeps the last write time, and Windows reports no change time.
pub(crate) fn recently_written(mtime_ms: u64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    now.abs_diff(mtime_ms) < COARSE_TIME_MS
}

/// A reparse point met where none may be (the error of [`Dir::open_dir`]), or a link Windows could
/// not resolve.
pub(crate) fn is_link_error(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<LinkRefused>())
        || matches!(
            e.raw_os_error(),
            Some(ERROR_CANT_ACCESS_FILE | ERROR_CANT_RESOLVE_FILENAME)
        )
}

/// "Not a folder".
pub(crate) fn is_not_dir(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotADirectory || e.raw_os_error() == Some(ERROR_DIRECTORY)
}

/// The code of an error whose [`io::ErrorKind`] says nothing useful: a reparse point is `forbidden`;
/// a file another program holds open or locked is a `conflict`; a bad or too long name is
/// `bad_request`.
pub(crate) fn os_error_code(e: &io::Error) -> Option<ErrorCode> {
    if is_link_error(e) {
        return Some(ErrorCode::Forbidden);
    }
    match e.raw_os_error() {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => Some(ErrorCode::Conflict),
        Some(ERROR_INVALID_NAME | ERROR_FILENAME_EXCED_RANGE) => Some(ErrorCode::BadRequest),
        _ => None,
    }
}

/// The device names Windows reserves in every folder (also with an extension: `nul.txt`).
const DEVICE_NAMES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// True for a name Windows may take as a device (`CON`, `NUL`, `COM1`, `LPT¹`, `nul.txt`, `aux .c`).
fn is_device_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = base.to_ascii_uppercase();
    if DEVICE_NAMES.contains(&upper.as_str()) {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && rest.len() == 1
        && matches!(rest[0], '0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}')
}

/// Windows' rules for one name of a request, on top of the contract's: refused are
///
/// - `:` (it names an alternate data stream: `.env:x`, `a::$DATA`, `.git::$INDEX_ALLOCATION`; it also
///   makes drive-relative forms such as `C:x`), `\` (a separator to Windows; the contract refuses it
///   already), `< > " | ? *` and control characters;
/// - a dot or a space at the end (Windows drops them, so `.env.` and `.env ` would name `.env` in
///   most programs);
/// - the device names (`CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9`, `CONIN$`,
///   `CONOUT$`), also with an extension.
///
/// Short 8.3 names (`GIT~1` for `.git`) are checked against the folder, not here: see
/// [`is_listed_name`].
pub(crate) fn check_name(name: &str) -> Result<(), &'static str> {
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || u32::from(c) < 0x20)
    {
        return Err("on Windows a name may not contain : \\ < > \" | ? * or control characters");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("on Windows a name may not end in a dot or a space");
    }
    if is_device_name(name) {
        return Err("on Windows a device name (CON, NUL, COM1, ...) cannot be a file name");
    }
    Ok(())
}

/// True when a name from a listing cannot be one component of a path.
pub(crate) fn has_separator(name: &OsStr) -> bool {
    name.as_encoded_bytes()
        .iter()
        .any(|b| matches!(b, b'/' | b'\\' | b':'))
}

/// True when `name` has the shape of a short 8.3 name (a base of 1 to 8 characters, then optionally a
/// dot and 1 to 3 more, no space). Only such a name can be a short alias.
fn could_be_short_name(name: &str) -> bool {
    let (base, ext) = match name.split_once('.') {
        Some((b, e)) => (b, Some(e)),
        None => (name, None),
    };
    let ext_ok = ext.is_none_or(|e| (1..=3).contains(&e.chars().count()) && !e.contains('.'));
    (1..=8).contains(&base.chars().count()) && ext_ok && !name.contains(' ')
}

/// True when `name` in the folder `parent` is missing, or is listed by the folder under that name (any
/// letter case). False when it exists only under another name: a short 8.3 alias (`ENV~1` for
/// `.env`, `GIT~1` for `.git`). Such a name would let a request reach a file the secret and tool
/// configuration rules know only by its long name; the caller refuses it.
///
/// Cheap for most names: one that cannot be a short name costs nothing, an existing entry that is not
/// a reparse point one `canonicalize` (which returns the long name); only a reparse point (which
/// `canonicalize` would follow) makes it read the folder's listing.
pub(crate) fn is_listed_name(parent: &Path, name: &str) -> io::Result<bool> {
    if !could_be_short_name(name) {
        return Ok(true);
    }
    let path = parent.join(name);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let want = name.to_lowercase();
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        let real = std::fs::canonicalize(&path)?;
        return Ok(real
            .file_name()
            .is_some_and(|n| n.to_str().is_some_and(|s| s.to_lowercase() == want)));
    }
    for entry in std::fs::read_dir(parent)? {
        let listed = entry?.file_name();
        if listed == name || listed.to_str().is_some_and(|s| s.to_lowercase() == want) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_paths_have_no_verbatim_prefix() {
        assert_eq!(
            user_path(Path::new(r"\\?\C:\work\a")),
            PathBuf::from(r"C:\work\a")
        );
        assert_eq!(
            user_path(Path::new(r"\\?\UNC\server\share\a")),
            PathBuf::from(r"\\server\share\a")
        );
        assert_eq!(user_path(Path::new(r"C:\work")), PathBuf::from(r"C:\work"));
        // Verbatim forms that have no ordinary spelling stay as they are.
        assert_eq!(
            user_path(Path::new(r"\\?\Volume{0}\a")),
            PathBuf::from(r"\\?\Volume{0}\a")
        );
    }

    /// The drive letter of a path such as `C:\...`, if it has one.
    fn drive_of(p: &Path) -> Option<char> {
        let s = user_path(p).to_string_lossy().into_owned();
        let mut c = s.chars();
        let letter = c.next()?;
        (c.next() == Some(':') && letter.is_ascii_alphabetic()).then_some(letter)
    }

    /// Unmounts a folder mounted with `mountvol` when the test ends, also when it fails.
    struct Unmount(PathBuf);

    impl Drop for Unmount {
        fn drop(&mut self) {
            let _ = std::process::Command::new("mountvol")
                .arg(&self.0)
                .arg("/D")
                .output();
        }
    }

    /// The gap the re-check closes: holding a folder does not stop another program from making the
    /// empty folder a mount point in place (`mountvol` does that; it needs an elevated process, as
    /// GitHub's runners are). Every call through the held folder must then refuse with the link
    /// error instead of reaching the mounted volume. Skipped with a note when it cannot mount.
    #[test]
    fn a_held_folder_made_a_mount_point_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir(root.join("a")).unwrap();
        let dir = open_root(&root).unwrap().open_dir(OsStr::new("a")).unwrap();
        let Some(drive) = drive_of(&root) else {
            eprintln!("skipped: the temporary folder has no drive letter");
            return;
        };
        let volume = std::process::Command::new("mountvol")
            .arg(format!("{drive}:\\"))
            .arg("/L")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        if !volume.starts_with(r"\\?\Volume{") {
            eprintln!("skipped: mountvol gave no volume name ({volume:?})");
            return;
        }
        // mountvol wants the folder in the usual spelling, with a backslash at the end.
        let mount_at = PathBuf::from(format!("{}\\", user_path(&root.join("a")).display()));
        let mounted = std::process::Command::new("mountvol")
            .arg(&mount_at)
            .arg(&volume)
            .output();
        if !mounted.as_ref().is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: mountvol could not mount the held folder ({mounted:?})");
            return;
        }
        let _unmount = Unmount(mount_at);
        // The held folder is now a mount point of the whole volume.
        let e = dir.stat_at(OsStr::new("Windows")).unwrap_err();
        assert!(is_link_error(&e), "stat_at: {e}");
        let e = dir.entries().unwrap_err();
        assert!(is_link_error(&e), "entries: {e}");
        let e = dir.open_dir(OsStr::new("Windows")).unwrap_err();
        assert!(is_link_error(&e), "open_dir: {e}");
        let e = dir.create_new(OsStr::new("smurg-test.txt"), None).unwrap_err();
        assert!(is_link_error(&e), "create_new: {e}");
    }

    #[test]
    fn windows_name_rules() {
        for bad in [
            ".env:x",
            "a::$DATA",
            ".git::$INDEX_ALLOCATION",
            "C:x",
            "a\\b",
            "a?",
            "a*",
            "a|b",
            "a\"b",
            "a<b",
            "a>b",
            "tab\there",
            ".env.",
            ".env ",
            "CON",
            "con",
            "nul.txt",
            "Aux .c",
            "COM1",
            "lpt9.log",
            "COM\u{00B9}",
            "CONIN$",
            "conout$.x",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?} must be refused");
        }
        for good in [
            "a.txt",
            ".env",
            "console.log",
            "COM10",
            "LPT",
            "nul_device",
            "com1x",
            "ab~1.txt",
        ] {
            assert!(check_name(good).is_ok(), "{good:?} must be allowed");
        }
    }

    #[test]
    fn separators_in_listed_names() {
        assert!(has_separator(OsStr::new("a:b")));
        assert!(has_separator(OsStr::new("a\\b")));
        assert!(has_separator(OsStr::new("a/b")));
        assert!(!has_separator(OsStr::new("a.b")));
    }

    #[test]
    fn short_name_shapes() {
        for yes in ["ENV~1", "GIT~1", "CLAUDE~1.MD", "SSH~1", "A.B", "ABCDEFGH.ABC"] {
            assert!(could_be_short_name(yes), "{yes}");
        }
        for no in [
            ".env",
            ".git",
            "CLAUDE.md.bak",
            "ABCDEFGHI",
            "A.ABCD",
            "a b",
            "settings.json",
        ] {
            assert!(!could_be_short_name(no), "{no}");
        }
    }

    #[test]
    fn epoch_conversion() {
        assert_eq!(ticks_to_unix_ms(EPOCH_DIFFERENCE_TICKS), 0);
        assert_eq!(ticks_to_unix_ms(EPOCH_DIFFERENCE_TICKS + 10_000), 1);
        assert_eq!(ticks_to_unix_ms(0), 0);
    }
}
