//! A long import (a film from the web, a big file) runs once. The same call again, from this kino
//! or from another command on the same data folder, joins the one under way instead of starting a
//! second download, and an answer that comes before the end says how far it is.
//!
//! Files: `<data folder>/cache/imports/<sha256 of the import>.json`, at most `MOST_FILES`, oldest
//! deleted. A file whose process is gone, or that was not touched for `SILENT`, is no import.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::render_jobs::is_alive;
use crate::types::{AgentError, ToolResponse};

/// How long a call waits before it answers with how far the import is.
pub(crate) const WAIT: Duration = Duration::from_secs(50);
/// How often one command says on its error output how far it is.
const SAY_EVERY: Duration = Duration::from_secs(15);
/// A file this large takes long enough to bring in to be worth joining.
pub(crate) const LONG_BYTES: u64 = 20 * 1024 * 1024;
const MOST_FILES: usize = 40;
/// A running import touches its file every `TOUCH`.
const TOUCH: Duration = Duration::from_secs(5);
const SILENT: Duration = Duration::from_secs(60);
/// An answer nobody was told is given to the next same call for this long.
const ANSWER_KEPT: Duration = Duration::from_secs(3_600);
const POLL: Duration = Duration::from_millis(250);

tokio::task_local! {
    /// The import this work belongs to.
    static NOW: Arc<Job>;
}

struct Job {
    path: PathBuf,
    started: u64,
    now: Mutex<Now>,
}

struct Now {
    doing: &'static str,
    done: u64,
    total: u64,
    written: Instant,
}

/// Says how far the running import is: `done` of `total`, bytes while "downloading". Cheap to call
/// for every chunk or frame. Outside a long import it does nothing.
pub(crate) fn tell(doing: &'static str, done: u64, total: u64) {
    let _ = NOW.try_with(|job| {
        let due = {
            let mut now = job.now.lock().unwrap_or_else(PoisonError::into_inner);
            let due = now.doing != doing || now.written.elapsed() >= Duration::from_secs(1);
            (now.doing, now.done, now.total) = (doing, done, total);
            if due {
                now.written = Instant::now();
            }
            due
        };
        if due {
            job.write();
        }
    });
}

/// `work` for another thread, still part of the import it is made in.
pub(crate) fn carried<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let job = NOW.try_with(Arc::clone).ok();
    move || match job {
        Some(job) => NOW.sync_scope(job, work),
        None => work(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Job {
    fn write(&self) {
        let now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = json!({ "pid": std::process::id(), "started": self.started, "at": now_ms(),
            "doing": now.doing, "done": now.done, "total": now.total });
        // An import goes on without its note: another call then starts its own.
        let _ = write_file(&self.path, &saved);
    }

    fn finish(&self, result: &Result<ToolResponse, AgentError>) {
        // Taken so that a last `tell` cannot write over the answer.
        let _now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let mut saved = json!({ "at": now_ms(), "started": self.started });
        match result {
            Ok(answer) => saved["answer"] = json!(answer),
            Err(error) => saved["failed"] = json!(error.to_string()),
        }
        let _ = write_file(&self.path, &saved);
    }
}

fn read_file(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_file(path: &Path, saved: &Value) -> std::io::Result<()> {
    let fresh = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&fresh, serde_json::to_vec(saved)?)?;
    fs::rename(fresh, path)
}

fn age(saved: &Value) -> Duration {
    Duration::from_millis(now_ms().saturating_sub(saved["at"].as_u64().unwrap_or(0)))
}

fn is_running(saved: &Value) -> bool {
    saved["pid"].as_u64().is_some_and(is_alive) && age(saved) < SILENT
}

/// The answer in a finished import's file. Reading it marks it as told.
fn take_answer(path: &Path, mut saved: Value) -> Option<Result<ToolResponse, AgentError>> {
    let result = match saved["failed"].as_str() {
        Some(why) => Err(match why.strip_prefix("not found: ") {
            Some(what) => AgentError::NotFound(what.to_string()),
            None => AgentError::InvalidInput(why.trim_start_matches("invalid input: ").to_string()),
        }),
        None => Ok(serde_json::from_value(saved["answer"].clone()).ok()?),
    };
    saved["told"] = json!(true);
    let _ = write_file(path, &saved);
    Some(result)
}

/// `downloading: 120 of 270 MB`, `looking for cuts: 43%`.
fn how_far(saved: &Value) -> String {
    let doing = saved["doing"].as_str().unwrap_or("starting");
    let number = |key: &str| saved[key].as_u64().unwrap_or(0);
    let (done, total) = (number("done"), number("total"));
    let megabytes = |bytes: u64| bytes.div_ceil(1024 * 1024);
    let seconds = now_ms().saturating_sub(number("started")) / 1000;
    let part = match (doing, total) {
        ("downloading", 0) if done > 0 => format!(": {} MB", megabytes(done)),
        (_, 0) => String::new(),
        ("downloading", _) => format!(": {} of {} MB", megabytes(done), megabytes(total)),
        _ => format!(": {}%", (done * 100 / total).min(100)),
    };
    format!("{doing}{part} ({seconds} s so far)")
}

/// What a claim of an import came to.
enum Claim {
    Mine(Arc<Job>),
    Running,
    Answered(Result<ToolResponse, AgentError>),
}

fn claim(folder: &Path, path: &Path) -> std::io::Result<Claim> {
    fs::create_dir_all(folder)?;
    // Held while the file is read and written, so two commands never both start the import.
    let lock = fs::File::create(folder.join("lock"))?;
    lock.lock()?;
    if let Some(saved) = read_file(path) {
        if is_running(&saved) {
            return Ok(Claim::Running);
        }
        let untold = saved["told"] != true && saved.get("answer").is_some();
        if untold
            && age(&saved) < ANSWER_KEPT
            && let Some(answer) = take_answer(path, saved)
        {
            return Ok(Claim::Answered(answer));
        }
    }
    delete_oldest(folder);
    let job = Arc::new(Job {
        path: path.to_path_buf(),
        started: now_ms(),
        now: Mutex::new(Now {
            doing: "starting",
            done: 0,
            total: 0,
            written: Instant::now(),
        }),
    });
    job.write();
    Ok(Claim::Mine(job))
}

fn delete_oldest(folder: &Path) {
    let mut kept: Vec<(SystemTime, PathBuf)> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| file.file_name() != "lock")
        .filter(|file| !read_file(&file.path()).is_some_and(|saved| is_running(&saved)))
        .filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path())))
        .collect();
    kept.sort();
    let over = (kept.len() + 1).saturating_sub(MOST_FILES);
    for (_, path) in kept.into_iter().take(over) {
        let _ = fs::remove_file(path);
    }
}

/// Runs `work`, the import that `what` names, or joins the one under way. After `wait` it answers
/// with how far the import is and `again`, the same call, which joins it.
pub(crate) async fn once(
    data_dir: &Path,
    what: &Value,
    again: &str,
    wait: Duration,
    work: impl Future<Output = Result<ToolResponse, AgentError>> + Send + 'static,
) -> Result<ToolResponse, AgentError> {
    let folder = data_dir.join("cache").join("imports");
    let key = Sha256::digest(what.to_string().as_bytes());
    let path = folder.join(format!("{key:x}.json"));
    match claim(&folder, &path)? {
        Claim::Answered(answer) => return answer,
        Claim::Running => {}
        Claim::Mine(job) => {
            crate::background::spawn(async move {
                let work = tokio::spawn(NOW.scope(Arc::clone(&job), Box::pin(work)));
                tokio::pin!(work);
                let result = loop {
                    match tokio::time::timeout(TOUCH, &mut work).await {
                        Ok(ended) => break ended,
                        Err(_) => job.write(),
                    }
                };
                let result = result.unwrap_or_else(|e| {
                    Err(AgentError::Internal(format!("the import stopped: {e}")))
                });
                job.finish(&result);
            });
        }
    }
    let begun = Instant::now();
    let mut said = Instant::now();
    loop {
        tokio::time::sleep(POLL.min(wait)).await;
        let saved = read_file(&path).unwrap_or_default();
        let ended = saved.get("answer").is_some() || saved.get("failed").is_some();
        if ended && let Some(answer) = take_answer(&path, saved.clone()) {
            return answer;
        }
        if !is_running(&saved) {
            return Err(AgentError::Internal(
                "The import stopped before it was finished. Make the same call again.".to_string(),
            ));
        }
        if crate::background::ends_with_call() && said.elapsed() >= SAY_EVERY {
            said = Instant::now();
            eprintln!("importing: {}", how_far(&saved));
        }
        if begun.elapsed() >= wait {
            let far = how_far(&saved);
            let data = json!({ "importing": true, "doing": saved["doing"], "done": saved["done"],
                "total": saved["total"] });
            return Ok(ToolResponse::ok(
                data,
                format!(
                    "Still importing: {far}. It goes on by itself. The same call again joins it and gives the finished answer; nothing is downloaded twice."
                ),
            )
            .with_next(again));
        }
    }
}

/// A new temp folder for a download. The folders of downloads that ended with their process are
/// deleted first.
pub(crate) fn download_folder(kind: &str) -> PathBuf {
    let start = format!("kino-{kind}-");
    let temp = std::env::temp_dir();
    for entry in fs::read_dir(&temp).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = name.strip_prefix(&start).and_then(|n| n.split('-').next());
        if pid
            .and_then(|pid| pid.parse().ok())
            .is_some_and(|pid| !is_alive(pid))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    temp.join(format!(
        "{start}{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn the_same_import_joins_the_one_under_way_and_says_how_far_it_is() {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("kino-import-jobs-{}", uuid::Uuid::new_v4()));
        let (what, short) = (json!({ "file": "archive:film" }), Duration::from_millis(60));
        let ask = |wait: Duration| {
            let (root, what) = (root.clone(), what.clone());
            async move {
                once(&root, &what, "project {}", wait, async {
                    RUNS.fetch_add(1, Ordering::SeqCst);
                    let work = carried(|| tell("downloading", 5 << 20, 20 << 20));
                    tokio::task::spawn_blocking(work).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    Ok(ToolResponse::ok(json!({}), "imported"))
                })
                .await
                .unwrap()
            }
        };
        let first = ask(short).await;
        assert!(
            first.text.contains("downloading: 5 of 20 MB"),
            "{}",
            first.text
        );
        assert_eq!(first.next.as_deref(), Some("project {}"));
        let long = Duration::from_secs(20);
        let (a, b) = tokio::join!(ask(long), ask(long));
        assert_eq!((a.text.as_str(), b.text.as_str()), ("imported", "imported"));
        assert_eq!(RUNS.load(Ordering::SeqCst), 1);

        // Told once: the next same call imports again. An answer nobody read is still given.
        assert!(ask(short).await.text.starts_with("Still importing"));
        assert_eq!(RUNS.load(Ordering::SeqCst), 2);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(ask(short).await.text, "imported");
        assert_eq!(RUNS.load(Ordering::SeqCst), 2);

        // A process that is gone runs nothing: its import starts again.
        let folder = root.join("cache/imports");
        let key = Sha256::digest(what.to_string().as_bytes());
        let gone = json!({ "pid": i32::MAX, "at": now_ms(), "started": 0, "doing": "downloading" });
        write_file(&folder.join(format!("{key:x}.json")), &gone).unwrap();
        assert_eq!(ask(long).await.text, "imported");
        assert_eq!(RUNS.load(Ordering::SeqCst), 3);
        let _ = fs::remove_dir_all(root);
    }
}
