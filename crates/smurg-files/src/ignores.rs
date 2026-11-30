//! Git's ignore rules for listings and the watcher, built with the `ignore` crate's [`Gitignore`]
//! matchers: `.gitignore` in every folder from the root down, `.git/info/exclude` of the root, and
//! the user's `core.excludesFile` (optional, [`IgnoreOptions::global`]). A deeper file wins over a
//! shallower one; inside a folder the last matching line wins (the `ignore` crate's rule); a path
//! under an ignored folder is ignored (git's rule: a folder that is ignored is not entered).
//!
//! The ignore files are read through the path guard's descriptor walk, so a `.gitignore` that is a
//! link is not followed.

use crate::guard::{Located, file_type, lstat_at};
use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rustix::fs::{FileType, Mode, OFlags};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The largest ignore file read; larger ones are skipped.
const MAX_IGNORE_FILE: u64 = 1024 * 1024;
/// Folders kept in a [`IgnoreCache`] before it starts over.
const MAX_CACHED_DIRS: usize = 4096;

/// Which ignore files apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IgnoreOptions {
    /// Also apply the user's global git excludes (`core.excludesFile`, `~/.config/git/ignore`).
    pub global: bool,
}

impl Default for IgnoreOptions {
    fn default() -> Self {
        IgnoreOptions { global: true }
    }
}

/// The matchers that apply inside one folder, highest precedence first.
#[derive(Clone, Default)]
pub(crate) struct Chain {
    matchers: Vec<Arc<Gitignore>>,
}

impl Chain {
    /// Whether `abs` (a path directly in the folder this chain is for) is ignored.
    pub(crate) fn ignored(&self, abs: &Path, is_dir: bool) -> bool {
        for m in &self.matchers {
            match m.matched(abs, is_dir) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        false
    }
}

/// Reads a small regular file relative to a folder descriptor, without following a link.
fn read_small(dir: &OwnedFd, name: &str) -> Option<String> {
    let st = lstat_at(dir, OsStr::new(name)).ok()??;
    if file_type(&st) != FileType::RegularFile || st.st_size as u64 > MAX_IGNORE_FILE {
        return None;
    }
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let mut f = std::fs::File::from(fd);
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut s = String::new();
    f.by_ref().take(MAX_IGNORE_FILE).read_to_string(&mut s).ok()?;
    Some(s)
}

fn build(dir_abs: &Path, text: &str) -> Option<Arc<Gitignore>> {
    let mut b = GitignoreBuilder::new(dir_abs);
    for line in text.lines() {
        // A bad line is skipped, as git does.
        let _ = b.add_line(None, line);
    }
    let gi = b.build().ok()?;
    (!gi.is_empty()).then(|| Arc::new(gi))
}

/// The root-level matchers: info/exclude and the global excludes (lowest precedence).
fn root_matchers(root: &Located, opts: IgnoreOptions) -> Vec<Arc<Gitignore>> {
    let mut v = Vec::new();
    // `.git/info/exclude` when `.git` is a folder (a linked worktree's `.git` is a file; its exclude
    // file lives in the main repository and is not read).
    if let Ok(fd) = root.root_fd()
        && let Ok(git) = rustix::fs::openat(
            &fd,
            ".git",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        && let Ok(info) = rustix::fs::openat(
            &git,
            "info",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        && let Some(text) = read_small(&info, "exclude")
        && let Some(m) = build(root.root(), &text)
    {
        v.push(m);
    }
    if opts.global {
        let (gi, _) = GitignoreBuilder::new(root.root()).build_global();
        if !gi.is_empty() {
            v.push(Arc::new(gi));
        }
    }
    v
}

/// The `.gitignore` matcher of one folder (given its descriptor).
fn dir_matcher(dir_fd: &OwnedFd, dir_abs: &Path) -> Option<Arc<Gitignore>> {
    let text = read_small(dir_fd, ".gitignore")?;
    build(dir_abs, &text)
}

/// Builds the chain for the folder `dir` and tells whether `dir` itself (or a folder above it) is
/// ignored. Used by listings; reads the ignore files fresh every time.
pub(crate) fn chain_for(dir: &Located, opts: IgnoreOptions) -> (Chain, bool) {
    let mut levels: Vec<Arc<Gitignore>> = Vec::new(); // shallow to deep
    let mut ignored = false;
    let comps = dir.components().to_vec();
    let base = root_matchers(dir, opts);
    let Ok(mut fd) = dir.root_fd() else {
        return (Chain::default(), false);
    };
    let mut abs = dir.root().to_path_buf();
    if let Some(m) = dir_matcher(&fd, &abs) {
        levels.push(m);
    }
    for c in &comps {
        let chain = make_chain(&levels, &base);
        let child = abs.join(c);
        if chain.ignored(&child, true) {
            ignored = true;
        }
        abs = child;
        match rustix::fs::openat(
            &fd,
            c.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(next) => fd = next,
            Err(_) => break,
        }
        if let Some(m) = dir_matcher(&fd, &abs) {
            levels.push(m);
        }
    }
    (make_chain(&levels, &base), ignored)
}

fn make_chain(levels: &[Arc<Gitignore>], base: &[Arc<Gitignore>]) -> Chain {
    let mut matchers: Vec<Arc<Gitignore>> = levels.iter().rev().cloned().collect();
    matchers.extend(base.iter().cloned());
    Chain { matchers }
}

/// A cache of per-folder matchers for the watcher, which checks many paths. [`IgnoreCache::clear`] when
/// an ignore file changes.
pub(crate) struct IgnoreCache {
    opts: IgnoreOptions,
    base: HashMap<PathBuf, Vec<Arc<Gitignore>>>,
    dirs: HashMap<PathBuf, Option<Arc<Gitignore>>>,
}

impl IgnoreCache {
    pub(crate) fn new(opts: IgnoreOptions) -> Self {
        IgnoreCache {
            opts,
            base: HashMap::new(),
            dirs: HashMap::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.base.clear();
        self.dirs.clear();
    }

    /// Whether the path (a located place, possibly gone) is ignored: some folder on the way is ignored,
    /// or the final name is.
    pub(crate) fn ignored(&mut self, loc: &Located, is_dir: bool) -> bool {
        if self.dirs.len() > MAX_CACHED_DIRS {
            self.dirs.clear();
        }
        let root = loc.root().to_path_buf();
        let base = match self.base.get(&root) {
            Some(b) => b.clone(),
            None => {
                let b = root_matchers(loc, self.opts);
                self.base.insert(root.clone(), b.clone());
                b
            }
        };
        let comps = loc.components();
        let mut levels: Vec<Arc<Gitignore>> = Vec::new();
        let mut abs = root.clone();
        let mut fd = loc.root_fd().ok();
        for (i, c) in comps.iter().enumerate() {
            // The matcher of the folder `abs`.
            let m = match self.dirs.get(&abs) {
                Some(m) => m.clone(),
                None => {
                    let m = fd.as_ref().and_then(|fd| dir_matcher(fd, &abs));
                    self.dirs.insert(abs.clone(), m.clone());
                    m
                }
            };
            if let Some(m) = m {
                levels.push(m);
            }
            let child = abs.join(c);
            let last = i + 1 == comps.len();
            if make_chain(&levels, &base).ignored(&child, if last { is_dir } else { true }) {
                return true;
            }
            if !last {
                fd = fd.and_then(|fd| {
                    rustix::fs::openat(
                        &fd,
                        c.as_os_str(),
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .ok()
                });
            }
            abs = child;
        }
        false
    }
}
