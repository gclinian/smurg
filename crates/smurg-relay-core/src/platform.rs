//! What a shell gives the core: storage, time, randomness and outbound HTTP for the OIDC token
//! exchange. The async methods return futures that are `Send` on native targets (so a tokio server can
//! run them on any thread) and carry no `Send` bound on `wasm32` (where the Worker's futures are not).

use serde_json::Value;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

/// A boxed future that is `Send` on native targets only (a trait with it can be a `dyn`).
#[cfg(not(target_arch = "wasm32"))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A boxed future that is `Send` on native targets only (a trait with it can be a `dyn`).
#[cfg(target_arch = "wasm32")]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// The API of another service that speaks JSON (the mailing service, the payment service), as the shell
/// reaches it with the service's key.
pub trait JsonApi: MaybeSend + MaybeSync {
    /// Sends one request: `path` is below the service's origin and already encoded. `once` is the name
    /// of a request that must not be done twice (`Idempotency-Key`). `Err` when no answer came. A shell
    /// never logs the request: it may hold a person's address.
    fn request(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
        once: Option<String>,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>>;
}

/// `Send` on native targets, nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
/// `Send` on native targets, nothing on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// `Sync` on native targets, nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}
/// `Sync` on native targets, nothing on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// A storage failure. The router answers `503` (fail closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError(pub String);

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "storage: {}", self.0)
    }
}

/// Small JSON values by key (claims, device logins, rate-limit windows). Keys are ASCII, at most 128
/// bytes; values are JSON text, at most a few KiB.
///
/// `expires_at_ms` is a hint for cleanup: the store may delete the entry after that time (milliseconds
/// since the epoch) and may also keep returning it; the core checks every expiry itself.
pub trait Storage: MaybeSync {
    /// The value under `key`.
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<String>, StorageError>> + MaybeSend;
    /// Stores `value` under `key`, replacing what was there.
    fn put(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> impl Future<Output = Result<(), StorageError>> + MaybeSend;
    /// Stores `value` only when nothing is stored under `key`, atomically; true when stored.
    fn put_if_absent(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend;
    /// Deletes `key` (no error when absent).
    fn delete(&self, key: &str) -> impl Future<Output = Result<(), StorageError>> + MaybeSend;
    /// Adds `by` to the number stored under `key` (0 when nothing, or no number, is stored there),
    /// atomically, and returns the new number. The entry never expires.
    fn add(&self, key: &str, by: u64) -> impl Future<Output = Result<u64, StorageError>> + MaybeSend;
    /// Stores `value` under `key` only when what is stored there is still `old` (`None`: nothing),
    /// atomically; true when stored. The entry never expires.
    fn swap(
        &self,
        key: &str,
        old: Option<String>,
        value: String,
    ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend;
}

/// The wall clock.
pub trait Clock: MaybeSend + MaybeSync {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64;
}

/// A cryptographically secure random source.
pub trait Random: MaybeSend + MaybeSync {
    /// Fills `buf`; an error makes the request fail (`503`), never a weaker value.
    fn fill(&self, buf: &mut [u8]) -> Result<(), String>;
}

/// An outbound HTTP request the core asks the shell to make (only the OIDC token exchange): always a
/// `POST` with an `application/x-www-form-urlencoded` body. The body holds the client secret: a shell
/// never logs it.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboundRequest {
    /// The absolute https URL.
    pub url: String,
    /// The headers to send (lowercase names).
    pub headers: Vec<(String, String)>,
    /// The form body.
    pub body: String,
}

impl fmt::Debug for OutboundRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundRequest")
            .field("url", &self.url)
            .field("body", &"<redacted>")
            .finish()
    }
}

/// The answer to an [`OutboundRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundResponse {
    /// The HTTP status.
    pub status: u16,
    /// The body (the core reads at most 64 KiB of it).
    pub body: Vec<u8>,
}

/// The shell's HTTP client for the Google OIDC token exchange (only the shell can do HTTP). A shell
/// applies a timeout (10 s) and returns `Err` for transport failures.
pub trait OidcClient: MaybeSync {
    /// Makes the request.
    fn post_form(
        &self,
        req: OutboundRequest,
    ) -> impl Future<Output = Result<OutboundResponse, String>> + MaybeSend;
}

/// An [`OidcClient`] for shells without one (the dev relay without Google): every call fails.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOidc;

impl OidcClient for NoOidc {
    #[allow(clippy::manual_async_fn)]
    fn post_form(
        &self,
        _req: OutboundRequest,
    ) -> impl Future<Output = Result<OutboundResponse, String>> + MaybeSend {
        async { Err("no OIDC client in this relay".to_string()) }
    }
}

/// [`Clock`] from the system time (native targets only).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

#[cfg(not(target_arch = "wasm32"))]
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}
