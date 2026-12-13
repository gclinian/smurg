//! The file watcher: `notify` events, coalesced, filtered and sent as [`FilesChanged`] values.
//!
//! The `notify` callback runs on the backend's thread and only records paths in a bounded set
//! (at most [`MAX_PENDING_PATHS`] per root; beyond that the root is reported as `""`, "rescan
//! everything") and wakes a tokio task. That task waits [`WatchOptions::coalesce`], takes the set,
//! drops `.git`, this crate's temporary files and ignored paths (in `spawn_blocking`), and sends one
//! [`FilesChanged`] per root on a bounded channel. Nothing blocks the backend thread and no queue grows
//! without bound: while the receiver is slow, new paths merge into the pending set.

use crate::error::{FilesError, Result};
use crate::guard::{Roots, is_git_name};
use crate::ignores::{IgnoreCache, IgnoreOptions};
use crate::tree::TEMP_PREFIX;
use notify::{Config, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use smurg_proto::types::FileRef;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// The most distinct changed paths kept per root between two notifications.
pub const MAX_PENDING_PATHS: usize = 512;

/// Files changed on disk: the shape of `PeerEvent::FilesChanged` and of the local `files` event
/// (`FilesEvent` without the workspace and machine, which the daemon adds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesChanged {
    /// The worktree; `None` for the workspace folder.
    pub worktree: Option<String>,
    /// The changed paths, relative, `/`-separated, sorted. `""` means "anything may have changed"
    /// (too many changes, or the backend lost events): list again from the top.
    pub paths: Vec<String>,
}

/// Watcher settings.
#[derive(Debug, Clone, Copy)]
pub struct WatchOptions {
    /// How long to gather changes before one notification.
    pub coalesce: Duration,
    /// Ignore rules.
    pub ignore: IgnoreOptions,
}

impl Default for WatchOptions {
    fn default() -> Self {
        WatchOptions {
            coalesce: Duration::from_millis(200),
            ignore: IgnoreOptions::default(),
        }
    }
}

#[derive(Default)]
struct Pending {
    per_root: BTreeMap<Option<String>, BTreeSet<String>>,
}

impl Pending {
    fn add(&mut self, root: Option<String>, rel: String) {
        let set = self.per_root.entry(root).or_default();
        if set.contains("") {
            return;
        }
        if set.len() >= MAX_PENDING_PATHS || rel.is_empty() {
            set.clear();
            set.insert(String::new());
        } else {
            set.insert(rel);
        }
    }
}

/// A running watcher over all roots of a [`Roots`]. Dropping it stops the watch and its task. When the
/// worktree list changes, drop it and start a new one with the new roots.
pub struct FileWatcher {
    _watcher: RecommendedWatcher,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Maps an absolute event path to (root key, relative path) or `None` when it is outside every root,
/// in `.git`, a temporary file, or not UTF-8.
fn classify(roots: &[(Option<String>, PathBuf)], p: &Path) -> Option<(Option<String>, String)> {
    // The longest root that contains the path (worktrees are normally outside the main folder).
    let (key, root) = roots
        .iter()
        .filter(|(_, r)| p.starts_with(r))
        .max_by_key(|(_, r)| r.as_os_str().len())?;
    let rel = p.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(n) => {
                if is_git_name(n) || n.to_string_lossy().starts_with(TEMP_PREFIX) {
                    return None;
                }
                parts.push(n.to_str()?.to_string());
            }
            _ => return None,
        }
    }
    Some((key.clone(), parts.join("/")))
}

/// The watcher's error. `notify` names the folders in its text: they are shown the way people write
/// them (on Windows without the `\\?\` prefix of the canonical form).
fn watch_error(mut e: notify::Error) -> FilesError {
    e.paths = e.paths.iter().map(|p| crate::sys::user_path(p)).collect();
    FilesError::internal(format!("watcher: {e}"))
}

impl FileWatcher {
    /// Starts watching every root (recursively, not following links) and sends coalesced changes on
    /// `tx`. Must be called inside a tokio runtime. The task ends when `tx`'s receiver is dropped.
    pub fn start(roots: &Roots, tx: mpsc::Sender<FilesChanged>, opts: WatchOptions) -> Result<FileWatcher> {
        let roots = Arc::new(roots.clone());
        let list = roots.all();
        let pending = Arc::new(Mutex::new(Pending::default()));
        let wake = Arc::new(Notify::new());

        let cb_list = list.clone();
        let cb_pending = pending.clone();
        let cb_wake = wake.clone();
        let handler = move |res: notify::Result<notify::Event>| {
            let mut g = match cb_pending.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            match res {
                Ok(ev) => {
                    if ev.need_rescan() {
                        for (k, _) in &cb_list {
                            g.add(k.clone(), String::new());
                        }
                    }
                    for p in &ev.paths {
                        if let Some((k, rel)) = classify(&cb_list, p) {
                            g.add(k, rel);
                        }
                    }
                }
                Err(_) => {
                    // The backend lost track (for example the inotify queue overflowed).
                    for (k, _) in &cb_list {
                        g.add(k.clone(), String::new());
                    }
                }
            }
            drop(g);
            cb_wake.notify_one();
        };
        let config = Config::default()
            .with_follow_symlinks(false)
            .with_event_kinds(EventKindMask::CORE);
        let mut watcher = RecommendedWatcher::new(handler, config).map_err(watch_error)?;
        for (_, path) in &list {
            watcher
                .watch(path, RecursiveMode::Recursive)
                .map_err(watch_error)?;
        }

        let task = tokio::spawn(async move {
            let cache = Arc::new(Mutex::new(IgnoreCache::new(opts.ignore)));
            loop {
                wake.notified().await;
                tokio::time::sleep(opts.coalesce).await;
                let taken = {
                    let mut g = match pending.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    std::mem::take(&mut g.per_root)
                };
                let roots = roots.clone();
                let cache = cache.clone();
                let filtered = tokio::task::spawn_blocking(move || filter(&roots, &cache, taken)).await;
                let Ok(filtered) = filtered else { continue };
                for ev in filtered {
                    if tx.send(ev).await.is_err() {
                        return;
                    }
                }
            }
        });
        Ok(FileWatcher {
            _watcher: watcher,
            task,
        })
    }
}

fn filter(
    roots: &Roots,
    cache: &Mutex<IgnoreCache>,
    taken: BTreeMap<Option<String>, BTreeSet<String>>,
) -> Vec<FilesChanged> {
    let mut cache = match cache.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    // A changed ignore file changes what is ignored: start the cache over.
    if taken
        .values()
        .flatten()
        .any(|p| p == ".gitignore" || p.ends_with("/.gitignore") || p.is_empty())
    {
        cache.clear();
    }
    let mut out = Vec::new();
    for (worktree, paths) in taken {
        let mut keep = Vec::new();
        for p in paths {
            if p.is_empty() {
                keep.push(p);
                continue;
            }
            let f = FileRef {
                worktree: worktree.clone(),
                path: p.clone(),
            };
            // Gone paths and paths behind links still count (a deletion is a change); only an
            // ignore match removes them.
            let Ok(loc) = roots.locate(&f, false) else {
                keep.push(p);
                continue;
            };
            let is_dir = std::fs::symlink_metadata(loc.abs_path())
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if !cache.ignored(&loc, is_dir) {
                keep.push(p);
            }
        }
        if !keep.is_empty() {
            out.push(FilesChanged {
                worktree,
                paths: keep,
            });
        }
    }
    out
}
