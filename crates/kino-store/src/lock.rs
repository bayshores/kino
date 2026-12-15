//! Reentrant per-root / per-project async serialization locks and advisory sibling file locks.
//!
//! Atomic rename of `store.json` replaces its inode, so cross-process locking MUST target a
//! stable sibling file (`.store.lock`) that is never unlinked or renamed over.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::atomic::{FILE_MODE, ensure_private_dir};

tokio::task_local! {
    static HELD_LOCKS: RefCell<HashSet<String>>;
}

/// Registry of per-key async mutexes shared across tasks in the same process.
#[derive(Debug, Default)]
pub struct KeyedMutexPool {
    map: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl KeyedMutexPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Arc<Mutex<()>> {
        let mut guard = self.map.lock().expect("lock pool poisoned");
        Arc::clone(
            guard
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    /// Clean up an entry if no other task holds a reference to it.
    pub fn prune_if_idle(&self, key: &str) {
        let mut guard = self.map.lock().expect("lock pool poisoned");
        if let Some(mutex) = guard.get(key)
            && Arc::strong_count(mutex) == 1
        {
            guard.remove(key);
        }
    }
}

/// Process-wide per-root store serialization pool matching `rootQueues` in `store.mjs`.
pub fn global_root_pool() -> &'static KeyedMutexPool {
    static POOL: OnceLock<KeyedMutexPool> = OnceLock::new();
    POOL.get_or_init(KeyedMutexPool::new)
}

/// Advisory OS file lock held on a sibling lock file (for example `<root>/.store.lock`).
pub struct AdvisoryFileLock {
    file: File,
}

impl AdvisoryFileLock {
    /// Acquire an exclusive advisory lock on `lock_path`, blocking on Tokio's blocking pool
    /// so the async runtime is never stalled.
    pub async fn acquire(lock_path: PathBuf) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || Self::acquire_blocking(&lock_path))
            .await
            .map_err(|err| io::Error::other(format!("file lock task panicked: {err}")))?
    }

    /// Synchronous acquisition for blocking call sites.
    pub fn acquire_blocking(lock_path: &Path) -> io::Result<Self> {
        if let Some(parent) = lock_path.parent() {
            ensure_private_dir(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(FILE_MODE)
            .open(lock_path)?;
        file.lock()?;
        Ok(Self { file })
    }
}

impl Drop for AdvisoryFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Reentrant async lock combining an in-process Tokio mutex queue and an optional OS advisory
/// sibling file lock. Matches `AsyncLocalStorage` reentrancy in `backend/project-writes.mjs`.
#[derive(Debug, Clone)]
pub struct ReentrantLock {
    key: String,
    lock_file: Option<PathBuf>,
    pool: Arc<KeyedMutexPool>,
}

impl ReentrantLock {
    /// Create a reentrant lock scoped to a directory with an advisory sibling `.store.lock`.
    pub fn for_root(root: &Path, lock_file_name: &str) -> Self {
        let canonical_key = format!("root:{}", root.display());
        Self {
            key: canonical_key,
            lock_file: Some(root.join(lock_file_name)),
            pool: Arc::new(KeyedMutexPool::new()),
        }
    }

    /// Create a reentrant lock backed by a shared pool (for multi-handle coordination in one process).
    pub fn with_pool(
        key: impl Into<String>,
        lock_file: Option<PathBuf>,
        pool: Arc<KeyedMutexPool>,
    ) -> Self {
        Self {
            key: key.into(),
            lock_file,
            pool,
        }
    }

    /// Create an in-memory-only reentrant lock (such as `createFileMutationLock`).
    pub fn in_memory(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            lock_file: None,
            pool: Arc::new(KeyedMutexPool::new()),
        }
    }

    /// True when the current async task already holds this lock.
    pub fn is_held_by_current_task(&self) -> bool {
        HELD_LOCKS
            .try_with(|set| set.borrow().contains(&self.key))
            .unwrap_or(false)
    }

    /// Run `work` while holding both the async mutex and (if configured) the advisory file lock.
    /// Nested calls inside the same async execution tree reenter immediately without deadlocking.
    pub async fn run_locked<F, Fut, T>(&self, work: F) -> io::Result<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        if self.is_held_by_current_task() {
            return Ok(work().await);
        }

        let mutex = self.pool.get(&self.key);
        let _guard: OwnedMutexGuard<()> = mutex.lock_owned().await;
        let _file_lock = match &self.lock_file {
            Some(path) => Some(AdvisoryFileLock::acquire(path.clone()).await?),
            None => None,
        };

        let existing = HELD_LOCKS
            .try_with(|set| set.borrow().clone())
            .unwrap_or_default();
        let mut next = existing;
        next.insert(self.key.clone());

        let result = HELD_LOCKS.scope(RefCell::new(next), work()).await;
        drop(_file_lock);
        drop(_guard);
        self.pool.prune_if_idle(&self.key);
        Ok(result)
    }
}

/// Run an async operation serialized on the process-wide root mutex and sibling `.store.lock`.
pub async fn run_root_serialized<F, Fut, T>(
    root: &Path,
    lock_file_name: &str,
    work: F,
) -> io::Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = T>,
{
    let key = format!("{}:{lock_file_name}", root.display());
    if HELD_LOCKS
        .try_with(|set| set.borrow().contains(&key))
        .unwrap_or(false)
    {
        return Ok(work().await);
    }

    let pool = global_root_pool();
    let mutex = pool.get(&key);
    let _guard = mutex.lock_owned().await;
    let _file_lock = AdvisoryFileLock::acquire(root.join(lock_file_name)).await?;

    let mut next = HELD_LOCKS
        .try_with(|set| set.borrow().clone())
        .unwrap_or_default();
    next.insert(key.clone());

    let result = HELD_LOCKS.scope(RefCell::new(next), work()).await;
    drop(_file_lock);
    drop(_guard);
    pool.prune_if_idle(&key);
    Ok(result)
}

/// Per-key FIFO async serializer (used for per-media-ID and per-project agent state writes).
#[derive(Debug, Default)]
pub struct KeyedSerialQueue {
    pool: KeyedMutexPool,
}

impl KeyedSerialQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run<F, Fut, T>(&self, key: &str, work: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let mutex = self.pool.get(key);
        let _guard = mutex.lock_owned().await;
        let result = work().await;
        drop(_guard);
        self.pool.prune_if_idle(key);
        result
    }
}
