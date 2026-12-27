//! An in-memory [`Storage`] for the dev relay and tests. Entries with an expiry are removed lazily
//! once the store's own clock passes it.

use crate::platform::{MaybeSend, Storage, StorageError};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

type Entries = HashMap<String, (String, Option<u64>)>;

/// A shared, thread-safe in-memory store. Clones share the same entries.
#[derive(Clone)]
pub struct MemoryStorage {
    entries: Arc<Mutex<Entries>>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl std::fmt::Debug for MemoryStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStorage").finish_non_exhaustive()
    }
}

impl MemoryStorage {
    /// An empty store whose expiry uses `now_ms` (milliseconds since the epoch).
    pub fn new(now_ms: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        MemoryStorage {
            entries: Arc::new(Mutex::new(HashMap::new())),
            now_ms: Arc::new(now_ms),
        }
    }

    /// An empty store that never expires anything.
    pub fn without_expiry() -> Self {
        MemoryStorage::new(|| 0)
    }

    fn with<T>(&self, f: impl FnOnce(&mut Entries, u64) -> T) -> Result<T, StorageError> {
        let now = (self.now_ms)();
        let mut g = self
            .entries
            .lock()
            .map_err(|_| StorageError("memory store poisoned".into()))?;
        g.retain(|_, (_, exp)| exp.is_none_or(|e| e > now));
        Ok(f(&mut g, now))
    }

    /// The number of live entries (tests).
    pub fn len(&self) -> usize {
        self.with(|m, _| m.len()).unwrap_or(0)
    }

    /// True when empty (tests).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The keys (tests).
    pub fn keys(&self) -> Vec<String> {
        self.with(|m, _| m.keys().cloned().collect()).unwrap_or_default()
    }
}

impl Storage for MemoryStorage {
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<String>, StorageError>> + MaybeSend {
        let r = self.with(|m, _| m.get(key).map(|(v, _)| v.clone()));
        async move { r }
    }

    fn put(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> impl Future<Output = Result<(), StorageError>> + MaybeSend {
        let r = self.with(|m, _| {
            m.insert(key.to_string(), (value, expires_at_ms));
        });
        async move { r }
    }

    fn put_if_absent(
        &self,
        key: &str,
        value: String,
        expires_at_ms: Option<u64>,
    ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend {
        let r = self.with(|m, _| {
            if m.contains_key(key) {
                false
            } else {
                m.insert(key.to_string(), (value, expires_at_ms));
                true
            }
        });
        async move { r }
    }

    fn delete(&self, key: &str) -> impl Future<Output = Result<(), StorageError>> + MaybeSend {
        let r = self.with(|m, _| {
            m.remove(key);
        });
        async move { r }
    }

    fn add(&self, key: &str, by: u64) -> impl Future<Output = Result<u64, StorageError>> + MaybeSend {
        let r = self.with(|m, _| {
            let n = m
                .get(key)
                .and_then(|(v, _)| v.parse::<u64>().ok())
                .unwrap_or(0)
                .saturating_add(by);
            m.insert(key.to_string(), (n.to_string(), None));
            n
        });
        async move { r }
    }

    fn swap(
        &self,
        key: &str,
        old: Option<String>,
        value: String,
    ) -> impl Future<Output = Result<bool, StorageError>> + MaybeSend {
        let r = self.with(|m, _| {
            let same = m.get(key).map(|(v, _)| v) == old.as_ref();
            if same {
                m.insert(key.to_string(), (value, None));
            }
            same
        });
        async move { r }
    }
}
