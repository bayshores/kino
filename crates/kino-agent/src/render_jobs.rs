//! Where render jobs are kept.
//!
//! A kino that stays open (the app, `kino serve`, an MCP server) draws its jobs itself and keeps
//! them in memory (`AgentService::render_jobs`). One `kino render` command with no kino running
//! would end with its call, so it hands the job to a second kino process (`hand_off`) and keeps
//! the job's record in a file, where the next command finds it: `wait`, `status`, `list`, `cancel`
//! and a second start of the same film.
//!
//! Files: `<data folder>/cache/render-jobs/<job id>.json`, at most `MOST_FILES`, oldest deleted.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext};

/// Finished job files kept; the oldest are deleted when a new job is handed over.
const MOST_FILES: usize = 40;
/// How long a handed-over job may take to say it has started.
const START_LIMIT: Duration = Duration::from_secs(20);

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("render-jobs")
}

fn file_of(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let safe = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| folder(data_dir).join(format!("{id}.json")))
}

/// Whether the job is still to be drawn or being drawn.
pub(crate) fn is_active(job: &Value) -> bool {
    matches!(job["status"].as_str(), Some("queued" | "running"))
}

pub(crate) fn is_alive(pid: u64) -> bool {
    // Signal 0 sends nothing: it only asks whether the process is there.
    i32::try_from(pid).is_ok_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

/// The job file as saved, without the call it holds. A job whose process is gone has failed.
fn read_file(path: &Path) -> Option<Value> {
    let mut job: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    if is_active(&job) && !job["pid"].as_u64().is_some_and(is_alive) {
        job["status"] = json!("failed");
        job["error"] = json!("kino stopped before the file was finished. Start the render again.");
    }
    Some(job)
}

fn write_file(path: &Path, job: &Value) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let fresh = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&fresh, serde_json::to_vec(job)?)?;
    fs::rename(fresh, path)
}

/// The job as other calls may see it: without the stored call.
fn shown(mut job: Value) -> Value {
    if let Some(map) = job.as_object_mut() {
        map.remove("call");
        map.remove("pid");
    }
    job
}

/// One job, from this process or from a job file.
pub(crate) async fn find(svc: &AgentService, id: &str) -> Option<Value> {
    if let Some(job) = svc.render_jobs().read().await.get(id) {
        return Some(shown(job.clone()));
    }
    read_file(&file_of(&svc.config().data_dir, id)?).map(shown)
}

/// Every job this process or a job file knows.
pub(crate) async fn all(svc: &AgentService) -> Vec<Value> {
    let mut jobs: Vec<Value> = {
        let known = svc.render_jobs().read().await;
        known.values().cloned().map(shown).collect()
    };
    let files = fs::read_dir(folder(&svc.config().data_dir));
    for file in files.into_iter().flatten().flatten() {
        let path = file.path();
        if path.extension().is_some_and(|end| end == "json")
            && let Some(job) = read_file(&path)
            && !jobs.iter().any(|known| known["id"] == job["id"])
        {
            jobs.push(shown(job));
        }
    }
    jobs
}

/// The job that is making this very film now, with the same settings.
pub(crate) async fn being_made(svc: &AgentService, key: &str) -> Option<Value> {
    let jobs = all(svc).await;
    jobs.into_iter()
        .find(|job| is_active(job) && job["key"] == key)
}

/// Changes a job's record: in memory, and in its file when it has one. A canceled job stays
/// canceled. None when nobody knows the job.
pub(crate) async fn change(
    svc: &AgentService,
    id: &str,
    fields: impl FnOnce(&mut Map<String, Value>),
) -> Option<Value> {
    let path = file_of(&svc.config().data_dir, id);
    let saved = path.as_deref().and_then(read_file);
    let mut jobs = svc.render_jobs().write().await;
    let mut job = jobs.get(id).cloned().or_else(|| saved.clone())?;
    let canceled = |job: &Value| job["status"] == "cancelled";
    if canceled(&job) || saved.as_ref().is_some_and(canceled) {
        job["status"] = json!("cancelled");
    } else {
        fields(job.as_object_mut()?);
    }
    if let Some(known) = jobs.get_mut(id) {
        *known = job.clone();
    }
    drop(jobs);
    if let (Some(path), Some(_)) = (path, saved) {
        // Its reader takes a job it cannot read as gone, and nothing here can say more.
        let _ = write_file(&path, &job);
    }
    Some(shown(job))
}

/// Gives the job to a second kino process that goes on after this command has ended: `exe
/// --data-dir <folder> render-job <id>` reads the job's file and makes the video (`take`).
pub(crate) async fn hand_off(
    svc: &AgentService,
    exe: &Path,
    mut job: Value,
    input: &Value,
    caller: &CallerContext,
) -> Result<(), AgentError> {
    let data_dir = &svc.config().data_dir;
    let id = job["id"].as_str().unwrap_or("").to_string();
    let path = file_of(data_dir, &id)
        .ok_or_else(|| AgentError::Internal(format!("\"{id}\" is not a job id.")))?;
    delete_oldest(data_dir);
    job["pid"] = json!(std::process::id());
    job["call"] = json!({ "input": input, "caller": caller, "approved": caller.approved });
    write_file(&path, &job)?;
    let mut command = Command::new(exe);
    command
        .arg("--data-dir")
        .arg(data_dir)
        .args(["render-job", &id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Its own group: closing the terminal's command does not stop the video half made.
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut worker = command
        .spawn()
        .map_err(|e| AgentError::Internal(format!("the render could not start: {e}")))?;
    let pid = worker.id();
    // Waited for on its own thread, so an ended worker is never taken for a living one.
    std::thread::spawn(move || worker.wait());
    // This command may end now only once the worker has put its own process id in the file.
    let deadline = tokio::time::Instant::now() + START_LIMIT;
    while tokio::time::Instant::now() < deadline {
        let taken = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|job| job["pid"] == json!(pid));
        if taken {
            return Ok(());
        }
        if !is_alive(u64::from(pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = fs::remove_file(&path);
    Err(AgentError::Internal(
        "the render could not start: its process ended at once.".to_string(),
    ))
}

/// The worker takes a handed-over job: its record is now this process's, and the call that asked
/// for it comes back as (input, caller).
pub(crate) async fn take(
    svc: &AgentService,
    id: &str,
) -> Result<(Value, CallerContext), AgentError> {
    let missing = || AgentError::NotFound(format!("Render job \"{id}\" not found."));
    let path = file_of(&svc.config().data_dir, id).ok_or_else(missing)?;
    let bytes = fs::read(&path).map_err(|_| missing())?;
    let mut job: Value = serde_json::from_slice(&bytes).map_err(|_| missing())?;
    let call = job["call"].take();
    job = shown(job);
    job["pid"] = json!(std::process::id());
    write_file(&path, &job)?;
    svc.render_jobs().write().await.insert(id.to_string(), job);
    let bad = |e: serde_json::Error| AgentError::Internal(format!("job {id}: {e}"));
    let mut caller: CallerContext = serde_json::from_value(call["caller"].clone()).map_err(bad)?;
    caller.approved = serde_json::from_value(call["approved"].clone()).map_err(bad)?;
    Ok((call["input"].clone(), caller))
}

/// Waits until another process has canceled the job (its file says so).
pub(crate) async fn canceled_elsewhere(data_dir: PathBuf, id: String) {
    let Some(path) = file_of(&data_dir, &id) else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if read_file(&path).is_some_and(|job| job["status"] == "cancelled") {
            return;
        }
    }
}

fn delete_oldest(data_dir: &Path) {
    let mut ended: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(folder(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| !read_file(&file.path()).is_some_and(|job| is_active(&job)))
        .filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path())))
        .collect();
    ended.sort();
    let over = (ended.len() + 1).saturating_sub(MOST_FILES);
    for (_, path) in ended.into_iter().take(over) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn another_command_finds_a_job_and_a_dead_process_has_failed_it() {
        let root = std::env::temp_dir().join(format!("kino-render-jobs-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::types::ServiceConfig::new(root.clone())).unwrap();
        let path = file_of(&root, "R-1").unwrap();
        let caller = CallerContext::for_channel("cli");
        let mut job = json!({ "id": "R-1", "key": "k", "status": "running",
            "pid": std::process::id(), "call": { "input": { "quality": "final" }, "caller": caller } });
        write_file(&path, &job).unwrap();
        let found = being_made(&svc, "k").await.unwrap();
        assert_eq!(found["id"], "R-1");
        assert!(found["call"].is_null() && found["pid"].is_null());
        assert!(being_made(&svc, "other").await.is_none());
        // The worker reads the call back, and its changes reach the file.
        let (input, back) = take(&svc, "R-1").await.unwrap();
        assert_eq!(
            (input["quality"].as_str(), back.channel.as_str()),
            (Some("final"), "cli")
        );
        change(&svc, "R-1", |job| {
            job.insert("status".into(), json!("cancelled"));
        })
        .await;
        assert_eq!(read_file(&path).unwrap()["status"], "cancelled");
        // Canceled stays canceled, whatever the worker still writes.
        change(&svc, "R-1", |job| {
            job.insert("status".into(), json!("completed"));
        })
        .await;
        assert_eq!(read_file(&path).unwrap()["status"], "cancelled");
        // No process has this id: the job can never finish.
        job["pid"] = json!(i32::MAX);
        write_file(&path, &job).unwrap();
        assert_eq!(read_file(&path).unwrap()["status"], "failed");
        let _ = fs::remove_dir_all(root);
    }
}
