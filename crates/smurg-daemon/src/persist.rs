//! The persistence actor: every state file is written by one task, in the order the writes were asked
//! for, each atomically (temporary file, fsync, rename) and off the async runtime.

use crate::util::write_atomic;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

struct Job {
    path: PathBuf,
    bytes: Vec<u8>,
    done: Option<oneshot::Sender<std::io::Result<()>>>,
}

/// A handle to the persistence actor.
#[derive(Clone)]
pub struct Persister {
    tx: mpsc::UnboundedSender<Job>,
}

impl Persister {
    /// Starts the actor on the current runtime. Files are written only while the state directory
    /// `root` exists: a removed state directory is never created again by a late write.
    pub fn start(root: PathBuf) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                let Job { path, bytes, done } = job;
                if path.as_os_str().is_empty() {
                    if let Some(done) = done {
                        let _ = done.send(Ok(()));
                    }
                    continue;
                }
                let p = path.clone();
                let root = root.clone();
                let r = tokio::task::spawn_blocking(move || {
                    if !root.is_dir() {
                        return Err(std::io::Error::other("the state directory is gone"));
                    }
                    write_atomic(&p, &bytes)
                })
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
                if let Err(e) = &r {
                    eprintln!("smurg daemon: cannot write {}: {e}", path.display());
                }
                if let Some(done) = done {
                    let _ = done.send(r);
                }
            }
        });
        Persister { tx }
    }

    /// Queues a write; returns at once.
    pub fn write(&self, path: PathBuf, bytes: Vec<u8>) {
        let _ = self.tx.send(Job {
            path,
            bytes,
            done: None,
        });
    }

    /// Queues a write and waits until it is on disk (and every write queued before it).
    pub async fn write_now(&self, path: PathBuf, bytes: Vec<u8>) -> std::io::Result<()> {
        let (done, wait) = oneshot::channel();
        self.tx
            .send(Job {
                path,
                bytes,
                done: Some(done),
            })
            .map_err(|_| std::io::Error::other("the persistence task has stopped"))?;
        wait.await
            .unwrap_or_else(|_| Err(std::io::Error::other("the persistence task has stopped")))
    }

    /// Waits until every write queued so far is done.
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        // An empty path is a barrier: the actor writes nothing for it.
        if self
            .tx
            .send(Job {
                path: PathBuf::new(),
                bytes: Vec::new(),
                done: Some(done),
            })
            .is_ok()
        {
            let _ = wait.await;
        }
    }
}
