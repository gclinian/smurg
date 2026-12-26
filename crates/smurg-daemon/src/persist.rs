//! The persistence actor: every state file is written by one task, off the async runtime, each write
//! atomic (temporary file, fsync, rename).
//!
//! Writes are coalesced: a file asked to be written again before the actor got to it is written once,
//! with the newest bytes, in the place of the first request. The queue therefore holds at most one entry
//! per file, and the number of files is bounded by the pruning rules of the state (section 11). The
//! bytes are made by the caller for one small file at a time (one mail, one task, the inbox
//! references), never for everything a workspace holds.

use crate::os::{FileId, file_id};
use crate::util::write_atomic;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, oneshot};

enum Job {
    Write(Vec<u8>),
    Remove,
}

#[derive(Default)]
struct Queue {
    order: Vec<PathBuf>,
    jobs: HashMap<PathBuf, Job>,
    barriers: Vec<oneshot::Sender<()>>,
    warned: bool,
}

/// The size of the queue above which the actor says that it falls behind (it never drops a write).
const QUEUE_WARN: usize = 20_000;

/// A handle to the persistence actor.
#[derive(Clone)]
pub struct Persister {
    q: Arc<Mutex<Queue>>,
    wake: Arc<Notify>,
    folder: Arc<Folder>,
}

/// The state folder the files go to.
struct Folder {
    root: PathBuf,
    /// The daemon's lock file in it, and which file that was when the daemon took it.
    lock: Option<(PathBuf, FileId)>,
}

impl Folder {
    /// False once the folder was deleted, and once another daemon made it again: what this one would
    /// still write is about another computer id then.
    fn is_ours(&self) -> bool {
        self.root.is_dir()
            && self
                .lock
                .as_ref()
                .is_none_or(|(path, id)| std::fs::metadata(path).map_or(true, |m| file_id(&m) == Some(*id)))
    }
}

fn lock(q: &Mutex<Queue>) -> std::sync::MutexGuard<'_, Queue> {
    q.lock().unwrap_or_else(|p| p.into_inner())
}

impl Persister {
    /// Starts the actor on the current runtime. Files are written only while the state directory
    /// `root` exists and the lock file `held` is still this daemon's: a removed state directory is never created
    /// again by a late write, and one that another daemon made since is not written to.
    pub fn start(root: PathBuf, held: Option<(PathBuf, FileId)>) -> Self {
        let folder = Arc::new(Folder { root, lock: held });
        let q = Arc::new(Mutex::new(Queue::default()));
        let wake = Arc::new(Notify::new());
        let p = Persister {
            q: q.clone(),
            wake: wake.clone(),
            folder: folder.clone(),
        };
        tokio::spawn(async move {
            loop {
                let notified = wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let (batch, barriers) = {
                    let mut g = lock(&q);
                    let order = std::mem::take(&mut g.order);
                    let mut jobs = std::mem::take(&mut g.jobs);
                    g.warned = false;
                    let batch: Vec<(PathBuf, Job)> = order
                        .into_iter()
                        .filter_map(|p| jobs.remove(&p).map(|j| (p, j)))
                        .collect();
                    (batch, std::mem::take(&mut g.barriers))
                };
                if batch.is_empty() && barriers.is_empty() {
                    notified.await;
                    continue;
                }
                let folder = folder.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    for (path, job) in batch {
                        if !folder.is_ours() {
                            break;
                        }
                        let r = match job {
                            Job::Write(bytes) => write_atomic(&path, &bytes),
                            Job::Remove => match std::fs::remove_file(&path) {
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                r => r,
                            },
                        };
                        if let Err(e) = r {
                            eprintln!("smurg daemon: cannot write {}: {e}", path.display());
                        }
                    }
                })
                .await;
                for b in barriers {
                    let _ = b.send(());
                }
            }
        });
        p
    }

    fn queue(&self, path: PathBuf, job: Job) {
        let mut g = lock(&self.q);
        if !g.jobs.contains_key(&path) {
            g.order.push(path.clone());
        }
        g.jobs.insert(path, job);
        if g.order.len() > QUEUE_WARN && !g.warned {
            g.warned = true;
            eprintln!(
                "smurg daemon: {} state files wait to be written (the disk is slow)",
                g.order.len()
            );
        }
        drop(g);
        self.wake.notify_one();
    }

    /// Queues a write; returns at once. A later write of the same file replaces this one.
    pub fn write(&self, path: PathBuf, bytes: Vec<u8>) {
        self.queue(path, Job::Write(bytes));
    }

    /// Queues the removal of a file; returns at once.
    pub fn remove(&self, path: PathBuf) {
        self.queue(path, Job::Remove);
    }

    /// Writes a file now, after every write queued before (and waits until it is on disk).
    pub async fn write_now(&self, path: PathBuf, bytes: Vec<u8>) -> std::io::Result<()> {
        self.flush().await;
        let folder = self.folder.clone();
        tokio::task::spawn_blocking(move || {
            if !folder.is_ours() {
                return Err(std::io::Error::other("the state directory is gone"));
            }
            write_atomic(&path, &bytes)
        })
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
    }

    /// Waits until every write queued so far is done.
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        lock(&self.q).barriers.push(done);
        self.wake.notify_one();
        let _ = wait.await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn coalesces_and_orders() {
        let d = tempfile::tempdir().unwrap();
        let p = Persister::start(d.path().to_path_buf(), None);
        let f = d.path().join("a/x.json");
        for i in 0..100 {
            p.write(f.clone(), format!("{i}").into_bytes());
        }
        p.flush().await;
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "99");
        p.remove(f.clone());
        p.flush().await;
        assert!(!f.exists());
        p.write_now(f.clone(), b"now".to_vec()).await.unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"now");
    }
}
