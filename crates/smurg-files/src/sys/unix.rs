//! Unix: folder descriptors and the `*at` calls of `rustix`, with `O_NOFOLLOW` everywhere.
//!
//! This is the code the crate always had, moved here unchanged in what it calls and with which flags.

// `stat` field types differ between platforms (Linux, macOS): the casts are needed elsewhere.
#![allow(clippy::unnecessary_cast)]

use super::{FileId, Fingerprint, Kind, Meta};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawMode};
use smurg_proto::ErrorCode;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// An open folder: a descriptor every call is relative to.
#[derive(Debug)]
pub(crate) struct Dir(OwnedFd);

fn meta(st: &rustix::fs::Stat) -> Meta {
    let kind = match FileType::from_raw_mode(st.st_mode as RawMode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Dir,
        FileType::Symlink => Kind::Link,
        _ => Kind::Other,
    };
    let id = FileId {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
    };
    let s = st.st_mtime as i64;
    let ns = st.st_mtime_nsec as i64;
    Meta {
        kind,
        size: st.st_size as u64,
        mtime_ms: (s.saturating_mul(1000).saturating_add(ns / 1_000_000)).max(0) as u64,
        id,
        keep: (st.st_mode as u32) & 0o7777,
        fp: Fingerprint {
            id,
            size: st.st_size as u64,
            mtime: (st.st_mtime as i128) * 1_000_000_000 + st.st_mtime_nsec as i128,
            ctime: (st.st_ctime as i128) * 1_000_000_000 + st.st_ctime_nsec as i128,
        },
    }
}

/// Opens a root folder by its path (following links: the caller compares the identity with the one
/// seen when the root was added).
pub(crate) fn open_root(path: &Path) -> io::Result<Dir> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(Dir)
    .map_err(io::Error::from)
}

/// The metadata of a path, following links (`stat`).
pub(crate) fn stat(path: &Path) -> io::Result<Meta> {
    rustix::fs::stat(path)
        .map(|st| meta(&st))
        .map_err(io::Error::from)
}

/// The metadata of an open file (`fstat`).
pub(crate) fn fstat(f: &File) -> io::Result<Meta> {
    rustix::fs::fstat(f).map(|st| meta(&st)).map_err(io::Error::from)
}

impl Dir {
    /// The folder's own metadata.
    pub(crate) fn meta(&self) -> io::Result<Meta> {
        rustix::fs::fstat(&self.0)
            .map(|st| meta(&st))
            .map_err(io::Error::from)
    }

    /// Opens the child folder `name` with `O_NOFOLLOW | O_DIRECTORY`: a link fails with `ELOOP` (or
    /// `ENOTDIR` on some systems), a file with `ENOTDIR`.
    pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Dir> {
        rustix::fs::openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(Dir)
        .map_err(io::Error::from)
    }

    /// `statat` without following a final link; `Ok(None)` when it does not exist.
    pub(crate) fn stat_at(&self, name: &OsStr) -> io::Result<Option<Meta>> {
        match rustix::fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(meta(&st))),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Opens the file `name` for reading with `O_NOFOLLOW | O_NONBLOCK` (a FIFO does not block).
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<File> {
        rustix::fs::openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from)
    }

    /// Creates the new file `name` for writing (`O_CREAT | O_EXCL | O_NOFOLLOW`: never an existing
    /// file or link). With `keep` (the permission bits of the file it will replace) it is created
    /// `0o600` and then given those bits; without, `0o666` and the umask applies.
    pub(crate) fn create_new(&self, name: &OsStr, keep: Option<u32>) -> io::Result<File> {
        let create_mode = if keep.is_some() {
            Mode::from_bits_truncate(0o600)
        } else {
            Mode::from_bits_truncate(0o666) // the umask applies
        };
        let fd = rustix::fs::openat(
            &self.0,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            create_mode,
        )?;
        if let Some(mode) = keep
            && let Err(e) = rustix::fs::fchmod(&fd, Mode::from_bits_truncate(mode as RawMode))
        {
            let _ = rustix::fs::unlinkat(&self.0, name, AtFlags::empty());
            return Err(e.into());
        }
        Ok(File::from(fd))
    }

    /// Creates the folder `name` (`0o777`, the umask applies).
    pub(crate) fn mkdir(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::mkdirat(&self.0, name, Mode::from_bits_truncate(0o777)).map_err(io::Error::from)
    }

    /// Renames `from` in this folder to `to` in `to_dir`, replacing a file there (`renameat`).
    pub(crate) fn rename(&self, from: &OsStr, to_dir: &Dir, to: &OsStr) -> io::Result<()> {
        rustix::fs::renameat(&self.0, from, &to_dir.0, to).map_err(io::Error::from)
    }

    /// Renames without ever replacing: `AlreadyExists` when `to` exists.
    pub(crate) fn rename_noreplace(&self, from: &OsStr, to_dir: &Dir, to: &OsStr) -> io::Result<()> {
        rename_noreplace(&self.0, from, &to_dir.0, to).map_err(io::Error::from)
    }

    /// Removes the entry `name` itself (a link is removed, never what it points to); `meta` is its
    /// metadata, a folder is removed with `AT_REMOVEDIR` (it must be empty).
    pub(crate) fn remove(&self, name: &OsStr, meta: &Meta) -> io::Result<()> {
        let flags = if meta.kind == Kind::Dir {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        rustix::fs::unlinkat(&self.0, name, flags).map_err(io::Error::from)
    }

    /// Removes the file `name` (a temporary file after a failed write).
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::unlinkat(&self.0, name, AtFlags::empty()).map_err(io::Error::from)
    }

    /// Makes a rename in this folder durable. Some file systems refuse `fsync` on a folder: not an
    /// error here.
    pub(crate) fn sync(&self) {
        let _ = rustix::fs::fsync(&self.0);
    }

    /// The names in this folder, without `.` and `..`. No metadata comes with them on Unix (`None`):
    /// the caller stats each name.
    pub(crate) fn entries(&self) -> io::Result<Vec<(OsString, Option<Meta>)>> {
        let mut out = Vec::new();
        let mut d = rustix::fs::Dir::read_from(&self.0)?;
        while let Some(ent) = d.read() {
            let ent = ent?;
            let raw = ent.file_name().to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            out.push((OsStr::from_bytes(raw).to_os_string(), None));
        }
        Ok(out)
    }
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

/// A link met where none may be: `ELOOP` from `O_NOFOLLOW`.
pub(crate) fn is_link_error(e: &io::Error) -> bool {
    e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
}

/// "Not a folder" (`ENOTDIR`), also what `O_NOFOLLOW | O_DIRECTORY` gives for a link on some systems.
pub(crate) fn is_not_dir(e: &io::Error) -> bool {
    e.raw_os_error() == Some(rustix::io::Errno::NOTDIR.raw_os_error())
}

/// The code of an error whose [`io::ErrorKind`] says nothing useful: a link loop or a link met with
/// `O_NOFOLLOW` (`ELOOP`) is `forbidden`, a name too long `bad_request`.
pub(crate) fn os_error_code(e: &io::Error) -> Option<ErrorCode> {
    match e.raw_os_error() {
        Some(n) if n == rustix::io::Errno::LOOP.raw_os_error() => Some(ErrorCode::Forbidden),
        Some(n) if n == rustix::io::Errno::NAMETOOLONG.raw_os_error() => Some(ErrorCode::BadRequest),
        _ => None,
    }
}

/// Unix has no name rules beyond the contract's (`/` and NUL cannot be in a name).
pub(crate) fn check_name(_name: &str) -> Result<(), &'static str> {
    Ok(())
}

/// A path as people write it: on Unix the path itself.
pub(crate) fn user_path(p: &Path) -> std::path::PathBuf {
    p.to_path_buf()
}

/// True when a name from a listing cannot be one component of a path (`/` in it).
pub(crate) fn has_separator(name: &OsStr) -> bool {
    name.as_bytes().contains(&b'/')
}
