//! Work that goes on after a call has answered: a long cut-out, clips to try, a scan of a video.
//!
//! A kino that stays open (the app, `kino serve`, an MCP server) finishes it on its own. One
//! `kino <verb>` command with no kino running ends with its call, and would take the work with it:
//! it says so first, so calls wait for their own work, and it ends once the rest is done.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use tokio::sync::watch;

static ENDS_WITH_CALL: AtomicBool = AtomicBool::new(false);
static WORKER: OnceLock<PathBuf> = OnceLock::new();
static LEFT: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::channel(0).0);

/// The longest one command waits for its own work.
const LONGEST: Duration = Duration::from_secs(3_600);

/// This process answers one call and ends.
pub fn ends_with_the_call() {
    ENDS_WITH_CALL.store(true, Ordering::Relaxed);
}

/// The kino program itself, which goes on with a render after this command has ended (`kino
/// render-job`, render_jobs.rs). Only the real `kino` command names it: tests have none.
pub fn set_worker(program: PathBuf) {
    let _ = WORKER.set(program);
}

/// The program to hand a render to, when this process ends with its call.
pub(crate) fn worker() -> Option<&'static Path> {
    WORKER
        .get()
        .filter(|_| ends_with_call())
        .map(PathBuf::as_path)
}

/// Whether this process ends with its call, so nothing goes on after the answer.
pub(crate) fn ends_with_call() -> bool {
    ENDS_WITH_CALL.load(Ordering::Relaxed)
}

/// How long a call waits for its work before it answers "still being made".
pub(crate) fn patience(usual: Duration) -> Duration {
    if ends_with_call() { LONGEST } else { usual }
}

/// `tokio::spawn` for work whose result a later call reads.
pub(crate) fn spawn<F>(work: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send,
{
    struct One;
    impl Drop for One {
        fn drop(&mut self) {
            LEFT.send_modify(|left| *left -= 1);
        }
    }
    LEFT.send_modify(|left| *left += 1);
    let one = One;
    tokio::spawn(async move {
        let _one = one;
        work.await
    })
}

/// For the start of a thread that works in the background: it must not compete with the preview
/// or an export for the fast cores.
pub(crate) fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes the scheduling class of the calling thread only.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// Waits until all of it is done.
pub async fn settled() {
    let mut left = LEFT.subscribe();
    let _ = tokio::time::timeout(LONGEST, left.wait_for(|left| *left == 0)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_ends_after_the_work_it_started() {
        static DONE: AtomicBool = AtomicBool::new(false);
        drop(spawn(async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            DONE.store(true, Ordering::Relaxed);
        }));
        settled().await;
        assert!(DONE.load(Ordering::Relaxed));
    }
}
