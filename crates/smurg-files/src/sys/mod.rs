//! The operating system calls of this crate, behind one small interface.
//!
//! The rest of the crate never calls the file system itself for a place inside a root: it walks
//! folders with a [`Dir`] (a handle of an open folder) and acts on one name inside such a folder.
//!
//! | | Unix (`unix.rs`) | Windows (`windows.rs`) |
//! |---|---|---|
//! | [`Dir`] | a folder descriptor; every call is `*at` relative to it | an open folder handle (and its parents' handles) plus the folder's path |
//! | no link followed | `O_NOFOLLOW` on every open, `AT_SYMLINK_NOFOLLOW` on every stat | `FILE_FLAG_OPEN_REPARSE_POINT` on every open; any reparse point counts as a link |
//! | the walk stays put | the next step is opened relative to the descriptor | every folder on the way stays open without `FILE_SHARE_DELETE`, so it cannot be renamed, moved or deleted while the call runs |
//! | identity | device and inode | volume serial number and file index |
//!
//! [`Meta`] is the part of a file's metadata the crate uses, the same on every system.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(not(any(unix, windows)))]
compile_error!("smurg-files needs a Unix system or Windows");

/// What a directory entry is, without following a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A regular file.
    File,
    /// A folder.
    Dir,
    /// A symbolic link. On Windows: any reparse point (a symbolic link, a junction, a mount point, a
    /// cloud placeholder, ...).
    Link,
    /// Anything else (a device, a socket, a FIFO): never served. Windows folders hold no such entries.
    #[cfg_attr(windows, allow(dead_code))]
    Other,
}

/// The identity of a file: two metadata with the same identity are the same file.
/// Unix: (device, inode). Windows: (volume serial number, file index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileId {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
}

/// A file's identity for change detection (the documents compare it to notice a change on disk).
/// Unix: (device, inode, size, mtime ns, ctime ns). Windows: (volume serial number, file index, size,
/// last write time, creation time); `GetFileInformationByHandle` has no change time, see
/// [`Meta::recently_written`] for what makes up for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    id: FileId,
    size: u64,
    mtime: i128,
    ctime: i128,
}

/// The metadata of one entry, as the crate uses it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Meta {
    /// The kind, without following a final link.
    pub(crate) kind: Kind,
    /// The size in bytes.
    pub(crate) size: u64,
    /// The last change of the content, ms since the epoch.
    pub(crate) mtime_ms: u64,
    /// The identity.
    pub(crate) id: FileId,
    /// What an atomic write copies to the new file: Unix the permission bits (`mode & 0o7777`),
    /// Windows the attributes `hidden`, `system`, `archive` and `not content indexed`.
    pub(crate) keep: u32,
    /// Windows: the entry has the folder attribute (a folder, or a link or junction to one). It
    /// decides how the entry is removed.
    #[cfg(windows)]
    pub(crate) dir_attr: bool,
    fp: Fingerprint,
}

impl Meta {
    /// The change-detection fingerprint.
    pub(crate) fn fingerprint(&self) -> Fingerprint {
        self.fp
    }

    /// True when an equal [`Fingerprint`] does not prove the file is unchanged. Never on Unix (the
    /// change time moves on every write). On Windows: the file was written less than 2 s ago, so a
    /// second write of the same size inside the same tick of the file system's clock could have kept
    /// the last write time; the documents then read the file and compare the text instead.
    pub(crate) fn recently_written(&self) -> bool {
        #[cfg(windows)]
        {
            windows::recently_written(self.mtime_ms)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}
