//! The crate's error: a stable [`ErrorCode`] from the contract plus a human message.

use smurg_proto::ErrorCode;
use std::fmt;
use std::io;

/// The result type of this crate.
pub type Result<T, E = FilesError> = std::result::Result<T, E>;

/// An error with a contract [`ErrorCode`]. The daemon maps it one to one onto
/// `smurg_proto::local::ErrorBody` / `smurg_proto::peer::PeerError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesError {
    /// The stable code (`forbidden`, `not_found`, `conflict`, `too_large`, `bad_request`, ...).
    pub code: ErrorCode,
    /// A message for people. It never contains an absolute path of this machine.
    pub message: String,
}

impl FilesError {
    /// A new error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        FilesError {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, message)
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    pub(crate) fn too_large(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::TooLarge, message)
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    /// Maps an I/O error on `what` (a relative path, for the message) to a code. Unknown errors are
    /// `internal`; a symbolic link met where none may be (`ELOOP`, `ENOTDIR` from `O_NOFOLLOW`) is
    /// `forbidden`.
    pub(crate) fn io(what: &str, e: io::Error) -> Self {
        use io::ErrorKind as K;
        let code = match e.kind() {
            K::NotFound => ErrorCode::NotFound,
            K::AlreadyExists => ErrorCode::Conflict,
            K::PermissionDenied => ErrorCode::Forbidden,
            K::DirectoryNotEmpty => ErrorCode::Conflict,
            K::InvalidFilename => ErrorCode::BadRequest,
            K::NotADirectory | K::IsADirectory => ErrorCode::BadRequest,
            K::CrossesDevices => ErrorCode::BadRequest,
            _ => match e.raw_os_error() {
                Some(n) if n == rustix::io::Errno::LOOP.raw_os_error() => ErrorCode::Forbidden,
                Some(n) if n == rustix::io::Errno::NAMETOOLONG.raw_os_error() => ErrorCode::BadRequest,
                _ => ErrorCode::Internal,
            },
        };
        FilesError::new(code, format!("{what:?}: {}", short_io(&e)))
    }

    pub(crate) fn errno(what: &str, e: rustix::io::Errno) -> Self {
        Self::io(what, io::Error::from(e))
    }
}

/// An I/O error's text without the "(os error N)" suffix.
fn short_io(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

impl fmt::Display for FilesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for FilesError {}

impl From<smurg_proto::Error> for FilesError {
    fn from(e: smurg_proto::Error) -> Self {
        // Path and name syntax errors from the contract are bad requests here.
        let code = match e.code() {
            ErrorCode::InvalidAddress | ErrorCode::InvalidId => ErrorCode::BadRequest,
            c => c,
        };
        FilesError::new(code, e.to_string())
    }
}
