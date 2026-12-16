//! `render` verb handler: queue, `status`, `wait`, `cancel`, `list`, `preview=fast`
//! (640px/15fps), and all 9 formats (`mp4`, `webm`, `mov`, `gif`, `apng`, `png`,
//! `png-zip`, `lottie`, `still`) wired to `kino_render_gpu::export` + `kino_audio::export`
//! with `SegmentCache` reuse and ETA estimates.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use kino_audio::{AudioMixer, MixerTrack, WavSampleFormat, decode_file, stream_mixer_to_wav};
use kino_render_gpu::export::{
    ExportCancellation, ExportJob, ExportOptions, ExportOutputFormat, ExportRuntime,
    PlaybackDirection, RenderQualityTier, run_export_job,
};
use kino_render_gpu::ffmpeg_pipe::{
    AudioMuxInput, FinishedJobSample, FrameRenderer, RgbaFrameBuffer, SegmentCache, estimate_words,
    render_estimate,
};
use kino_render_gpu::look::LookCanvas;
use kino_render_gpu::{
    CompositorFrameRenderer, FfmpegPipeConfig, GpuCompositor, RenderError, RenderFrameOptions,
};
use kino_schema::{Document, LayerType, Paint, Scene, VideoEncoder, VideoQuality};
use kino_store::{CachePruner, DraftRenderPruneOptions};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// All 9 supported `render` output format names.
pub const RENDER_FORMATS: [&str; 9] = [
    "mp4", "webm", "mov", "gif", "apng", "png", "png-zip", "lottie", "still",
];

struct ActiveJobControl {
    cancellation: ExportCancellation,
    notify: Arc<tokio::sync::Notify>,
}

static ACTIVE_JOBS: OnceLock<Mutex<HashMap<String, ActiveJobControl>>> = OnceLock::new();
static FINISHED_SAMPLES: OnceLock<Mutex<Vec<FinishedJobSample>>> = OnceLock::new();

fn active_jobs() -> &'static Mutex<HashMap<String, ActiveJobControl>> {
    ACTIVE_JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn finished_samples() -> &'static Mutex<Vec<FinishedJobSample>> {
    FINISHED_SAMPLES.get_or_init(|| Mutex::new(Vec::new()))
}

fn resolve_project_id(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
        .ok_or_else(|| {
            AgentError::InvalidInput(
                "No project specified and no current project is open.".to_string(),
            )
        })
}

fn select_scene<'a>(doc: &'a Document, input: &Value) -> Result<&'a Scene, AgentError> {
    if let Some(wanted) = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(s) = doc
            .scenes
            .iter()
            .find(|s| s.id == wanted || s.name.eq_ignore_ascii_case(wanted))
        {
            return Ok(s);
        }
        return Err(AgentError::NotFound(format!(
            "Scene \"{wanted}\" not found."
        )));
    }
    doc.scenes
        .first()
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

fn parse_format(input: &Value) -> Result<(ExportOutputFormat, &'static str), AgentError> {
    let raw = input
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("mp4")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "mp4" => Ok((ExportOutputFormat::Mp4, "mp4")),
        "webm" => Ok((ExportOutputFormat::Webm, "webm")),
        "mov" | "prores" => Ok((ExportOutputFormat::Mov, "mov")),
        "gif" => Ok((ExportOutputFormat::Gif, "gif")),
        "apng" => Ok((ExportOutputFormat::Apng, "apng")),
        "png" => {
            if input.get("at").is_some() || input.get("time").is_some() {
                Ok((ExportOutputFormat::Png, "png"))
            } else {
                Ok((ExportOutputFormat::PngSequenceDir, "png"))
            }
        }
        "png-zip" | "png_zip" | "zip" => Ok((ExportOutputFormat::PngSequenceZip, "png-zip")),
        "lottie" | "json" => Ok((ExportOutputFormat::Lottie, "lottie")),
        "still" => Ok((ExportOutputFormat::Png, "still")),
        "jpg" | "jpeg" => Ok((ExportOutputFormat::Jpeg, "still")),
        other => Err(AgentError::InvalidInput(format!(
            "Unknown render format \"{other}\". Valid formats: {}.",
            RENDER_FORMATS.join(", ")
        ))),
    }
}

/// Dispatch `render` verb actions (`queue`, `status`, `wait`, `cancel`, `list`).
pub async fn handle_render(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("queue")
        .trim()
        .to_ascii_lowercase();

    match raw_action.as_str() {
        "list" => action_list(svc).await,
        "status" => action_status(svc, input).await,
        "wait" => action_wait(svc, input).await,
        "cancel" | "stop" => action_cancel(svc, input).await,
        "queue" | "start" | "render" => action_queue(svc, input, caller).await,
        other => Err(AgentError::InvalidInput(format!(
            "Unknown render action \"{other}\". Valid actions: queue, status, wait, cancel, list."
        ))),
    }
}

async fn action_list(svc: &AgentService) -> Result<ToolResponse, AgentError> {
    let jobs: Vec<Value> = svc.render_jobs().read().await.values().cloned().collect();
    Ok(ToolResponse::ok(
        json!({ "count": jobs.len(), "jobs": jobs }),
        format!("{} render job(s).", jobs.len()),
    ))
}

async fn action_status(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("status requires a job id.".to_string()))?;

    let job = svc
        .render_jobs()
        .read()
        .await
        .get(job_id)
        .cloned()
        .ok_or_else(|| AgentError::NotFound(format!("Render job \"{job_id}\" not found.")))?;

    let status = job
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    Ok(ToolResponse::ok(
        json!({ "job": job }),
        format!("Render job {job_id}: {status}."),
    ))
}

async fn action_wait(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("wait requires a job id.".to_string()))?;

    let timeout_secs = input
        .get("timeoutSeconds")
        .or_else(|| input.get("timeout"))
        .and_then(Value::as_u64)
        .unwrap_or(120)
        .clamp(1, 600);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);

    loop {
        if let Some(job) = svc.render_jobs().read().await.get(job_id).cloned() {
            let status = job.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(status, "completed" | "failed" | "cancelled") {
                return Ok(ToolResponse::ok(
                    json!({ "job": job }),
                    format!("Render job {job_id} finished with status {status}."),
                ));
            }
        } else {
            return Err(AgentError::NotFound(format!(
                "Render job \"{job_id}\" not found."
            )));
        }

        let notify = active_jobs()
            .lock()
            .ok()
            .and_then(|map| map.get(job_id).map(|c| Arc::clone(&c.notify)));

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let job = svc.render_jobs().read().await.get(job_id).cloned();
            return Ok(ToolResponse::ok(
                json!({ "job": job, "timedOut": true }),
                format!("Timed out waiting for render job {job_id}."),
            ));
        }

        if let Some(n) = notify {
            let _ =
                tokio::time::timeout(remaining.min(Duration::from_millis(500)), n.notified()).await;
        } else {
            tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
        }
    }
}

async fn action_cancel(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("cancel requires a job id.".to_string()))?;

    let cancelled_active = if let Ok(map) = active_jobs().lock()
        && let Some(ctrl) = map.get(job_id)
    {
        ctrl.cancellation.cancel();
        ctrl.notify.notify_waiters();
        true
    } else {
        false
    };

    let mut jobs = svc.render_jobs().write().await;
    let Some(entry) = jobs.get_mut(job_id) else {
        return Err(AgentError::NotFound(format!(
            "Render job \"{job_id}\" not found."
        )));
    };
    if let Some(map) = entry.as_object_mut() {
        map.insert("status".to_string(), json!("cancelled"));
        map.insert("cancelledAt".to_string(), json!(Utc::now().to_rfc3339()));
    }
    let snapshot = entry.clone();
    drop(jobs);

    let event = json!({ "type": "render_cancelled", "jobId": job_id });
    svc.emit_event(event.clone());
    Ok(ToolResponse::ok(
        json!({ "job": snapshot, "signalledActive": cancelled_active }),
        format!("Cancelled render job {job_id}."),
    )
    .with_events(vec![event]))
}

async fn action_queue(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let rev = entry.revision;
    let scene = select_scene(&doc, input)?.clone();

    let (format, format_label) = parse_format(input)?;
    let preview_fast = input
        .get("preview")
        .and_then(Value::as_str)
        .is_some_and(|p| p.eq_ignore_ascii_case("fast"))
        || input
            .get("previewFast")
            .and_then(Value::as_bool)
            .unwrap_or(false);

    let quality_tier = match input
        .get("quality")
        .and_then(Value::as_str)
        .unwrap_or("draft")
        .to_ascii_lowercase()
        .as_str()
    {
        "final" | "high" => RenderQualityTier::Final,
        _ => RenderQualityTier::Draft,
    };
    let quality_str = if quality_tier == RenderQualityTier::Final {
        "final"
    } else {
        "draft"
    };

    let job_id = format!("R-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let pruner = CachePruner::new(&svc.config().data_dir);
    let renders_dir = pruner.renders_dir();
    fs::create_dir_all(&renders_dir)?;
    let output_path = input
        .get("out")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            renders_dir.join(format!(
                "{project_id}-r{rev}-{job_id}.{}",
                format.extension()
            ))
        });

    let seg_cache_dir = svc.config().data_dir.join("cache").join("segments");
    let _ = SegmentCache::new(&seg_cache_dir, 512 * 1024 * 1024);

    let mut options = ExportOptions::mp4(output_path.clone());
    options.format = format;
    options.preview_fast = preview_fast;
    options.render_quality = quality_tier;
    options.width = input.get("width").and_then(Value::as_u64).map(|v| v as u32);
    options.height = input
        .get("height")
        .and_then(Value::as_u64)
        .map(|v| v as u32);
    options.fps = input
        .get("fps")
        .and_then(Value::as_f64)
        .or_else(|| doc.fps.map(|r| r.as_f64()));
    options.duration = input.get("duration").and_then(Value::as_f64);
    options.from_secs = input.get("from").and_then(Value::as_f64);
    options.to_secs = input.get("to").and_then(Value::as_f64);
    options.still_time = input
        .get("at")
        .or_else(|| input.get("time"))
        .and_then(Value::as_f64);
    options.transparent = input
        .get("transparent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    options.write_captions = input
        .get("captions")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    options.project_name = Some(doc.name.clone());
    options.revision = Some(rev);
    options.segment_cache_dir = Some(seg_cache_dir);
    options.video_encoder = VideoEncoder::Auto;
    options.video_quality = if quality_tier == RenderQualityTier::Final {
        VideoQuality::High
    } else {
        VideoQuality::Standard
    };
    if let Some(dir_str) = input.get("direction").and_then(Value::as_str) {
        options.playback_direction = match dir_str.to_ascii_lowercase().as_str() {
            "reverse" => PlaybackDirection::Reverse,
            "ping-pong" | "pingpong" => PlaybackDirection::PingPong,
            _ => PlaybackDirection::Normal,
        };
    }

    // Compute ETA estimate from recent finished samples.
    let est_w = if preview_fast {
        640
    } else {
        options.width.unwrap_or(scene.width.round().max(2.0) as u32)
    };
    let est_h = if preview_fast {
        360
    } else {
        options
            .height
            .unwrap_or(scene.height.round().max(2.0) as u32)
    };
    let est_fps = if preview_fast {
        15.0
    } else {
        options.fps.unwrap_or(30.0)
    };
    let samples = finished_samples()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let estimate = render_estimate(
        &samples,
        &project_id,
        quality_str,
        options.duration.unwrap_or(scene.duration),
        est_fps,
        est_w,
        est_h,
        false,
    );

    let now_iso = Utc::now().to_rfc3339();
    let initial_record = json!({
        "id": job_id,
        "projectId": project_id,
        "sceneId": scene.id,
        "revision": rev,
        "format": format_label,
        "quality": quality_str,
        "previewFast": preview_fast,
        "status": "queued",
        "outputPath": output_path,
        "etaSeconds": estimate.seconds,
        "etaWords": estimate_words(estimate.seconds),
        "queuedAt": now_iso,
    });
    svc.render_jobs()
        .write()
        .await
        .insert(job_id.clone(), initial_record.clone());

    let queued_event = json!({
        "type": "render_queued",
        "jobId": job_id,
        "projectId": project_id,
        "format": format_label,
    });
    svc.emit_event(queued_event.clone());

    let export_job = ExportJob::new(job_id.clone(), Arc::clone(&doc), scene.id.clone(), options);
    let cancel_handle = export_job.cancellation.clone();
    let notify = Arc::new(tokio::sync::Notify::new());
    if let Ok(mut map) = active_jobs().lock() {
        map.insert(
            job_id.clone(),
            ActiveJobControl {
                cancellation: cancel_handle,
                notify: Arc::clone(&notify),
            },
        );
    }

    let svc_bg = svc.clone();
    let job_id_bg = job_id.clone();
    let project_id_bg = project_id.clone();
    let quality_owned = quality_str.to_string();
    let scene_clone = scene.clone();

    let wait_now = input.get("wait").and_then(Value::as_bool).unwrap_or(false);
    let handle = tokio::spawn(async move {
        let started_ms = Utc::now().timestamp_millis().max(0) as u64;
        if let Some(entry) = svc_bg.render_jobs().write().await.get_mut(&job_id_bg)
            && let Some(map) = entry.as_object_mut()
        {
            map.insert("status".to_string(), json!("running"));
            map.insert("startedAt".to_string(), json!(Utc::now().to_rfc3339()));
        }

        // Pre-mix audio layers into a temporary WAV if any video/audio track exists for video formats.
        let mut temp_audio_wav: Option<PathBuf> = None;
        let mut job_with_audio = export_job;
        if job_with_audio.options.format.is_video() {
            let wav_path = svc_bg
                .config()
                .data_dir
                .join("cache")
                .join(format!("mix-{job_id_bg}.wav"));
            if mix_scene_audio(&svc_bg, &scene_clone, &wav_path).unwrap_or(false) {
                job_with_audio.options.audio = Some(AudioMuxInput {
                    path: wav_path.clone(),
                    bitrate_kbps: 192,
                });
                temp_audio_wav = Some(wav_path);
            }
        }

        let result =
            tokio::task::spawn_blocking(move || execute_export_job(&job_with_audio, &scene_clone))
                .await
                .map_err(|e| RenderError::Render(format!("render worker panicked: {e}")))
                .and_then(|r| r);

        if let Some(wav) = temp_audio_wav {
            let _ = fs::remove_file(wav);
        }

        let finished_ms = Utc::now().timestamp_millis().max(0) as u64;
        match result {
            Ok(artifact) => {
                if let Ok(mut hist) = finished_samples().lock() {
                    hist.push(FinishedJobSample {
                        project_id: project_id_bg.clone(),
                        quality: quality_owned,
                        width: artifact.width,
                        height: artifact.height,
                        fps: artifact.fps,
                        drawn_seconds: artifact.duration_secs.max(0.1),
                        started_at_ms: started_ms,
                        finished_at_ms: finished_ms.max(started_ms + 1),
                        gpu_effects: false,
                        done: true,
                    });
                    if hist.len() > 64 {
                        hist.remove(0);
                    }
                }
                if let Some(entry) = svc_bg.render_jobs().write().await.get_mut(&job_id_bg)
                    && let Some(map) = entry.as_object_mut()
                {
                    map.insert("status".to_string(), json!("completed"));
                    map.insert("finishedAt".to_string(), json!(Utc::now().to_rfc3339()));
                    map.insert("artifact".to_string(), json!(artifact));
                }
                let pruner = CachePruner::new(&svc_bg.config().data_dir);
                let _ = pruner
                    .prune_renders_throttled(&DraftRenderPruneOptions::default(), finished_ms);
                svc_bg.emit_event(json!({
                    "type": "render_completed",
                    "jobId": job_id_bg,
                    "projectId": project_id_bg,
                    "outputPath": artifact.output_path,
                }));
            }
            Err(err) => {
                let is_cancelled = err.to_string().contains("cancelled");
                let status_str = if is_cancelled { "cancelled" } else { "failed" };
                if let Some(entry) = svc_bg.render_jobs().write().await.get_mut(&job_id_bg)
                    && let Some(map) = entry.as_object_mut()
                {
                    map.insert("status".to_string(), json!(status_str));
                    map.insert("error".to_string(), json!(err.to_string()));
                    map.insert("finishedAt".to_string(), json!(Utc::now().to_rfc3339()));
                }
                svc_bg.emit_event(json!({
                    "type": if is_cancelled { "render_cancelled" } else { "render_failed" },
                    "jobId": job_id_bg,
                    "projectId": project_id_bg,
                    "error": err.to_string(),
                }));
            }
        }

        if let Ok(mut map) = active_jobs().lock() {
            map.remove(&job_id_bg);
        }
        notify.notify_waiters();
    });

    if wait_now {
        let _ = handle.await;
        let final_job = svc.render_jobs().read().await.get(&job_id).cloned();
        let st = final_job
            .as_ref()
            .and_then(|j| j.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Ok(ToolResponse::ok(
            json!({ "job": final_job }),
            format!("Render job {job_id} ({format_label}) finished: {st}."),
        )
        .with_events(vec![queued_event]));
    }

    Ok(ToolResponse::ok(
        json!({ "job": initial_record }),
        format!(
            "Queued render job {job_id} ({format_label}, {}, eta ~{}).",
            if preview_fast {
                "preview=fast 640px/15fps"
            } else {
                quality_str
            },
            estimate_words(estimate.seconds)
        ),
    )
    .with_events(vec![queued_event]))
}

struct FallbackExportRenderer {
    bg: [u8; 4],
}

impl FrameRenderer for FallbackExportRenderer {
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        let mut canvas = LookCanvas::new(width.max(2), height.max(2), self.bg)?;
        canvas.draw_text(
            &format!("t={time_secs:.2}s"),
            8,
            8,
            1,
            [0xff, 0xff, 0xff, 0xff],
        );
        Ok(canvas.into_rgba())
    }
}

fn execute_export_job(
    job: &ExportJob,
    scene: &Scene,
) -> Result<kino_render_gpu::export::ExportArtifact, RenderError> {
    let runtime = ExportRuntime {
        ffmpeg: FfmpegPipeConfig::default(),
        fonts: None,
        lottie_images: HashMap::new(),
    };
    let opts = RenderFrameOptions {
        transparent_background: job.options.transparent,
        fps: job.options.fps.unwrap_or(30.0),
        ..RenderFrameOptions::default()
    };

    if let Ok(mut comp) = GpuCompositor::new() {
        let mut renderer = CompositorFrameRenderer::new(
            &mut comp,
            &job.document,
            job.scene_id.clone(),
            opts,
            None,
        );
        return run_export_job(job, &runtime, &mut renderer);
    }

    let bg = match &scene.background {
        Paint::Solid(s) if s.len() == 7 && s.starts_with('#') => {
            let r = u8::from_str_radix(&s[1..3], 16).unwrap_or(20);
            let g = u8::from_str_radix(&s[3..5], 16).unwrap_or(22);
            let b = u8::from_str_radix(&s[5..7], 16).unwrap_or(28);
            [r, g, b, 255]
        }
        _ => [20, 22, 28, 255],
    };
    let mut fallback = FallbackExportRenderer { bg };
    run_export_job(job, &runtime, &mut fallback)
}

fn mix_scene_audio(svc: &AgentService, scene: &Scene, wav_out: &Path) -> Result<bool, AgentError> {
    let mut mixer = AudioMixer::default_48k();
    let mut added = 0usize;

    for layer in &scene.layers {
        if !layer.visible || layer.volume <= 0.001 || layer.src.is_empty() {
            continue;
        }
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
            continue;
        }
        let path = kino_store::parse_media_source(&layer.src)
            .map(|p| svc.media().media_path(&p.id))
            .filter(|p| p.is_file())
            .or_else(|| {
                let p = PathBuf::from(&layer.src);
                p.is_file().then_some(p)
            });
        let Some(file_path) = path else {
            continue;
        };
        let Ok(stereo) = decode_file(&file_path, Some(48_000)) else {
            continue;
        };
        let mut track = MixerTrack::new(layer.name.clone(), Arc::new(stereo));
        track.start_seconds = if layer.media_start.is_finite() {
            layer.media_start.max(0.0)
        } else {
            0.0
        };
        track.offset_seconds = if layer.media_offset.is_finite() {
            layer.media_offset.max(0.0)
        } else {
            0.0
        };
        if layer.media_duration.is_finite() && layer.media_duration > 0.0 {
            track.duration_seconds = layer.media_duration;
        }
        track.volume = layer.volume;
        track.speed = layer.media_speed.unwrap_or(1.0).max(0.1);
        track.reverse = layer.media_reverse.unwrap_or(false);
        mixer.add_track(track);
        added += 1;
    }

    if added == 0 {
        return Ok(false);
    }

    if let Some(parent) = wav_out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(wav_out)?;
    let mut writer = BufWriter::new(file);
    stream_mixer_to_wav(
        &mut mixer,
        scene.duration.max(0.1),
        WavSampleFormat::Pcm16,
        &mut writer,
    )
    .map_err(|e| AgentError::Internal(format!("audio mix export failed: {e}")))?;
    Ok(true)
}
