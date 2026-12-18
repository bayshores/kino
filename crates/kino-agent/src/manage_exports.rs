//! `project {action:"manage", options:{resource:"exports", action, ...}}`: an export queue of one
//! or more scenes saved into a folder (backend/agent/reach-exports.mjs). Each scene is one render
//! job of the `render` verb, so an export passes the same gates, approvals and checks; the queue
//! groups them under one batch id for status, wait, cancel, resume, zip and close.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// The longest one wait answers in, as the original's (WAIT_LIMIT_MS).
const WAIT_LIMIT: Duration = Duration::from_secs(55);
/// Open queues kept in memory; the oldest goes first past this.
const MAX_BATCHES: usize = 64;

#[derive(Clone)]
struct Job {
    scene_id: String,
    name: String,
    /// The render input the job was queued with, sent again on resume.
    input: Value,
    job_id: String,
}

#[derive(Clone)]
struct Batch {
    project: String,
    rev: u64,
    quality: String,
    format: String,
    options: Value,
    output: PathBuf,
    jobs: Vec<Job>,
    made: Instant,
}

fn batches() -> &'static Mutex<HashMap<String, Batch>> {
    static BATCHES: OnceLock<Mutex<HashMap<String, Batch>>> = OnceLock::new();
    BATCHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bad(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

fn locked() -> std::sync::MutexGuard<'static, HashMap<String, Batch>> {
    batches()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The render format and file extension for an export format (`exportProfile`); `None` for a
/// PNG sequence, written as a folder of frames.
fn render_format(format: &str) -> Result<(&'static str, Option<&'static str>), AgentError> {
    Ok(match format {
        "mp4" => ("mp4", Some("mp4")),
        "webm" => ("webm", Some("webm")),
        "mov" => ("mov", Some("mov")),
        "gif" => ("gif", Some("gif")),
        "apng" => ("apng", Some("apng")),
        "png" => ("still", Some("png")),
        "jpeg" | "jpg" => ("jpeg", Some("jpg")),
        "lottie" => ("lottie", Some("json")),
        "png-sequence" => ("png", None),
        "png-zip" => ("png-zip", Some("zip")),
        other => {
            return Err(bad(format!(
                "Unknown export format \"{other}\". Formats: png, jpeg, apng, lottie, png-sequence, mp4, webm, mov, gif."
            )));
        }
    })
}

/// A scene's file name (`exportFileName`): no control or path characters, no leading dots.
fn file_name(name: &str, extension: Option<&str>) -> String {
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let base = base.trim_start_matches('.').trim();
    let base: String = base.chars().take(160).collect();
    let base = if base.is_empty() { "Scene" } else { &base };
    match extension {
        Some(ext) => format!("{base}.{ext}"),
        None => base.to_string(),
    }
}

/// A path in `folder` that no file and no other job of this queue holds: `name`, else
/// `name-2`, `name-3`, ... before the extension (`unusedPath`).
fn unused_path(folder: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    let mut candidate = folder.join(name);
    let mut suffix = 2;
    while taken.contains(&candidate) || candidate.exists() {
        candidate = folder.join(format!("{stem}-{suffix}{ext}"));
        suffix += 1;
    }
    candidate
}

/// The scenes an export draws (`selectedScenes`): the ones named in sceneIds, or every scene
/// but the components.
fn selected_scenes(
    document: &kino_schema::Document,
    scene_ids: Option<&Value>,
) -> Result<Vec<String>, AgentError> {
    let choose = || bad("Choose one or more distinct scene IDs to export.");
    let ids: Vec<String> = match scene_ids {
        None | Some(Value::Null) => document
            .scenes
            .iter()
            .filter(|scene| !scene.is_component)
            .map(|scene| scene.id.clone())
            .collect(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|id| id.as_str().map(str::to_string).ok_or_else(choose))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(choose()),
    };
    let distinct: std::collections::HashSet<&String> = ids.iter().collect();
    if ids.is_empty() || distinct.len() != ids.len() {
        return Err(choose());
    }
    if ids
        .iter()
        .any(|id| !document.scenes.iter().any(|scene| &scene.id == id))
    {
        return Err(bad("One of the selected scenes is no longer in the file."));
    }
    Ok(ids)
}

async fn job_records(svc: &AgentService, batch: &Batch) -> Vec<Value> {
    let jobs = svc.render_jobs().read().await;
    batch
        .jobs
        .iter()
        .map(|job| {
            let record = jobs.get(&job.job_id).cloned().unwrap_or(Value::Null);
            let status = match record["status"].as_str().unwrap_or("queued") {
                "cancelled" => "canceled",
                other => other,
            };
            let mut entry = json!({
                "id": job.job_id, "sceneId": job.scene_id, "name": job.name, "status": status,
            });
            if status == "completed"
                && let Some(path) = record["artifact"]["outputPath"].as_str()
            {
                entry["path"] = json!(path);
            }
            if let Some(error) = record["error"].as_str().filter(|_| status == "failed") {
                entry["error"] = json!(error);
            }
            entry
        })
        .collect()
}

fn terminal(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "canceled")
}

/// The queue's status from its jobs: running while one is, else canceled, failed or completed.
fn queue_status(jobs: &[Value]) -> &'static str {
    let has = |status: &str| jobs.iter().any(|job| job["status"] == status);
    if jobs
        .iter()
        .any(|job| !terminal(job["status"].as_str().unwrap_or("")))
    {
        "running"
    } else if has("canceled") {
        "canceled"
    } else if has("failed") {
        "failed"
    } else {
        "completed"
    }
}

async fn snapshot(svc: &AgentService, id: &str, batch: &Batch) -> Value {
    let jobs = job_records(svc, batch).await;
    json!({
        "batch": id, "project": batch.project, "rev": batch.rev, "quality": batch.quality,
        "status": queue_status(&jobs), "options": batch.options, "jobs": jobs,
        "output": batch.output,
    })
}

/// Queues one scene's render; `Err` holds the render's own answer when it did not queue (a gate,
/// a check or an approval).
async fn queue(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<Result<String, ToolResponse>, AgentError> {
    let reply = Box::pin(crate::render::handle_render(svc, input, caller)).await?;
    Ok(match reply.data["job"]["id"].as_str() {
        Some(id) if reply.ok => Ok(id.to_string()),
        _ => Err(reply),
    })
}

async fn cancel_jobs(svc: &AgentService, ids: &[String]) {
    for id in ids {
        let input = json!({ "action": "cancel", "id": id });
        let _ = Box::pin(crate::render::handle_render(
            svc,
            &input,
            &CallerContext::default(),
        ))
        .await;
    }
}

async fn active_ids(svc: &AgentService, batch: &Batch) -> Vec<String> {
    job_records(svc, batch)
        .await
        .into_iter()
        .filter(|job| !terminal(job["status"].as_str().unwrap_or("")))
        .filter_map(|job| job["id"].as_str().map(str::to_string))
        .collect()
}

/// Runs one exports action for `project` (the project the call names or the open one).
pub async fn exports_action(
    svc: &AgentService,
    options: &Value,
    action: &str,
    project: &str,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project}\" not found.")))?;
    if action == "start" {
        return start(svc, options, &entry.document, entry.revision, caller).await;
    }
    let id = options
        .get("batch")
        .or_else(|| options.get("batchId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !matches!(
        action,
        "status" | "wait" | "cancel" | "resume" | "zip" | "close"
    ) {
        return Err(bad(format!(
            "Unknown export action \"{action}\". Choose start, status, wait, cancel, resume, zip or close."
        )));
    }
    if id.is_empty() {
        return Err(bad("This export action needs batch."));
    }
    let batch = locked()
        .get(&id)
        .filter(|batch| batch.project == project)
        .cloned()
        .ok_or_else(|| bad("No open export queue with that batch ID for this project."))?;
    match action {
        "status" => {
            let data = snapshot(svc, &id, &batch).await;
            Ok(ToolResponse::ok(data.clone(), data.to_string()))
        }
        "wait" => {
            let asked = options
                .get("timeout_s")
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite())
                .map_or(WAIT_LIMIT, |s| {
                    Duration::from_secs_f64(s.max(0.0)).min(WAIT_LIMIT)
                });
            let deadline = Instant::now() + asked;
            loop {
                let data = snapshot(svc, &id, &batch).await;
                if data["status"] != "running" || Instant::now() >= deadline {
                    return Ok(ToolResponse::ok(data.clone(), data.to_string()));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        "cancel" => {
            let active = active_ids(svc, &batch).await;
            if active.is_empty() {
                return Err(bad("This export queue has no active work to cancel."));
            }
            cancel_jobs(svc, &active).await;
            let data = snapshot(svc, &id, &batch).await;
            let words = format!("{id} canceled at rev {}.", batch.rev);
            Ok(ToolResponse::ok(data, words))
        }
        "resume" => {
            let records = job_records(svc, &batch).await;
            if queue_status(&records) != "canceled" {
                return Err(bad("Only a canceled export queue can be resumed."));
            }
            let mut resumed = batch.clone();
            for (job, record) in resumed.jobs.iter_mut().zip(&records) {
                if record["status"] != "canceled" {
                    continue;
                }
                match queue(svc, &job.input, caller).await? {
                    Ok(new_id) => job.job_id = new_id,
                    Err(reply) => return Ok(reply),
                }
            }
            locked().insert(id.clone(), resumed.clone());
            let data = snapshot(svc, &id, &resumed).await;
            let words = format!("{id} resumed at rev {}.", batch.rev);
            Ok(ToolResponse::ok(data, words))
        }
        "zip" => {
            let data = snapshot(svc, &id, &batch).await;
            if data["status"] == "running" {
                return Err(bad(
                    "Wait for the export queue to finish before creating a ZIP.",
                ));
            }
            fs::create_dir_all(&batch.output)?;
            let short: String = id.chars().take(8).collect();
            let name = format!("{project}-r{}-{short}.zip", batch.rev);
            let target = unused_path(&batch.output, &name, &[]);
            let files: Vec<PathBuf> = data["jobs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|job| job["path"].as_str().map(PathBuf::from))
                .collect();
            write_zip(&target, &files)?;
            let mut data = data;
            data["zip"] = json!(target);
            let base = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let words = format!("{base} saved at {}.", target.display());
            Ok(ToolResponse::ok(data, words))
        }
        _ => {
            cancel_jobs(svc, &active_ids(svc, &batch).await).await;
            locked().remove(&id);
            let words = format!(
                "{id} closed; its saved files stay in {}.",
                batch.output.display()
            );
            Ok(ToolResponse::ok(
                json!({ "batch": id, "closed": true, "rev": batch.rev }),
                words,
            ))
        }
    }
}

/// A ZIP of the queue's files, a folder (a PNG sequence) as its frames under the folder's name;
/// written beside the target first so a half-written archive never has the final name.
fn write_zip(target: &Path, files: &[PathBuf]) -> Result<(), AgentError> {
    let temporary = target.with_extension(format!("{}.tmp", Uuid::new_v4().simple()));
    let written = (|| -> std::io::Result<()> {
        let mut zip = zip::ZipWriter::new(fs::File::create(&temporary)?);
        let options = zip::write::SimpleFileOptions::default();
        let mut add = |path: &Path, name: String| -> std::io::Result<()> {
            zip.start_file(name, options)
                .map_err(std::io::Error::other)?;
            zip.write_all(&fs::read(path)?)
        };
        for file in files {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if file.is_dir() {
                let mut frames: Vec<PathBuf> = fs::read_dir(file)?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_file())
                    .collect();
                frames.sort();
                for frame in frames {
                    let inner = frame
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    add(&frame, format!("{name}/{inner}"))?;
                }
            } else {
                add(file, name)?;
            }
        }
        zip.finish().map_err(std::io::Error::other)?;
        fs::rename(&temporary, target)
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(AgentError::Internal(format!(
            "Could not write the ZIP: {error}"
        )));
    }
    Ok(())
}

async fn start(
    svc: &AgentService,
    options: &Value,
    document: &kino_schema::Document,
    rev: u64,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let scene_ids = selected_scenes(document, options.get("sceneIds"))?;
    let quality = match options.get("quality") {
        None | Some(Value::Null) => "draft",
        Some(value) => match value.as_str() {
            Some(q @ ("draft" | "final")) => q,
            _ => return Err(bad("quality is draft or final.")),
        },
    };
    let settings = options
        .get("options")
        .filter(|o| o.is_object())
        .ok_or_else(|| bad("start needs export settings in options."))?;
    let out = match options.get("out") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| bad("out must be a non-empty output folder path."))?,
        ),
    };
    let format = settings["format"].as_str().unwrap_or("mp4").to_lowercase();
    let (render_as, extension) = render_format(&format)?;
    if render_as == "jpeg" && settings["transparent"].as_bool() == Some(true) {
        return Err(bad(
            "A JPEG cannot be transparent. Leave transparent out (see-through areas take the scene's background color, or black when it has none), or export a PNG.",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let output = out.unwrap_or_else(|| {
        svc.config()
            .data_dir
            .join("agent")
            .join("exports")
            .join(&document.id)
            .join(format!("r{rev}-{id}"))
    });
    fs::create_dir_all(&output)?;
    let mut jobs = Vec::new();
    let mut taken = Vec::new();
    for scene_id in &scene_ids {
        let Some(scene) = document.scenes.iter().find(|s| &s.id == scene_id) else {
            continue;
        };
        let path = unused_path(&output, &file_name(&scene.name, extension), &taken);
        taken.push(path.clone());
        let mut input = json!({
            "project": document.id, "scene": scene.id, "format": render_as,
            "quality": quality, "out": path,
        });
        for key in [
            "width",
            "height",
            "fps",
            "transparent",
            "motionBlur",
            "shutterAngle",
            "motionSamples",
            "dither",
            "loudness",
            "captions",
        ] {
            if let Some(value) = settings.get(key).filter(|v| !v.is_null()) {
                input[key] = value.clone();
            }
        }
        if let Some(time) = settings.get("time").filter(|v| v.is_number()) {
            input["at"] = time.clone();
        } else if extension == Some("png") || render_as == "jpeg" {
            input["at"] = json!(0);
        }
        if let Some(direction) = settings["playbackDirection"].as_str() {
            input["direction"] = json!(direction);
        }
        // A draft is half size at 30fps (fps up to 30) unless options give a width, height or size.
        if quality == "draft" {
            if settings.get("width").is_none() && settings.get("height").is_none() {
                let half = |value: f64| ((value / 4.0).round() * 2.0).max(2.0);
                let (w, h) = (half(scene.width), half(scene.height));
                let scale = (crate::render::DRAFT_LONG_SIDE / w.max(h)).min(1.0);
                input["width"] = json!(((w * scale / 2.0).round() * 2.0).max(2.0) as u32);
                input["height"] = json!(((h * scale / 2.0).round() * 2.0).max(2.0) as u32);
            }
            let fps = settings["fps"]
                .as_f64()
                .or_else(|| document.fps.map(|r| r.as_f64()))
                .unwrap_or(crate::render::DRAFT_FPS);
            input["fps"] = json!(fps.min(crate::render::DRAFT_FPS));
        }
        match queue(svc, &input, caller).await? {
            Ok(job_id) => jobs.push(Job {
                scene_id: scene.id.clone(),
                name: scene.name.clone(),
                input,
                job_id,
            }),
            Err(reply) => {
                let queued: Vec<String> = jobs.iter().map(|job| job.job_id.clone()).collect();
                cancel_jobs(svc, &queued).await;
                return Ok(reply);
            }
        }
    }
    let batch = Batch {
        project: document.id.clone(),
        rev,
        quality: quality.to_string(),
        format: format.clone(),
        options: settings.clone(),
        output,
        jobs,
        made: Instant::now(),
    };
    {
        let mut all = locked();
        while all.len() >= MAX_BATCHES {
            let Some(oldest) = all
                .iter()
                .min_by_key(|(_, b)| b.made)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            all.remove(&oldest);
        }
        all.insert(id.clone(), batch.clone());
    }
    let data = snapshot(svc, &id, &batch).await;
    let count = scene_ids.len();
    let draft_note = if quality == "draft" {
        " A draft is half size at 30fps (fps up to 30) unless options give a width, height or size; quality:\"final\" uses the size and fps in options."
    } else {
        ""
    };
    let words = format!(
        "{id} started {quality} {} for {count} scene{} at rev {rev}.{draft_note} Use project manage {{resource:\"exports\", action:\"wait\", batch:\"{id}\"}} for the saved files.",
        batch.format,
        if count == 1 { "" } else { "s" }
    );
    Ok(ToolResponse::ok(data, words))
}
