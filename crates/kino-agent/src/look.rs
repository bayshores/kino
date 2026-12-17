//! `look` verb handler. The modes that draw moments of the video (`sheet`, `frame`, `frames`,
//! `zoom`, `strip`, `compare`, `changed`, `variants`, `source`) are in `look_frames`; the others
//! (`board`, `review`, `filmstrip`, `motion`, `grid`, `safe`, `alpha`, `bounds`, `palette`,
//! `audio`, `shots`, `poster`, `proxy`) are here.
//!
//! Backed by `kino_render_gpu::look` + `GpuCompositor` with bounded LRU cache pruning under
//! `<data_dir>/cache/look` via `kino_store::CachePruner`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use chrono::Utc;
use kino_anim::evaluate_scene;
use kino_audio::{decode_file, extract_waveform_peaks_default};
use kino_blocks::safe_area;
use kino_render_gpu::ffmpeg_pipe::{RgbaFrameBuffer, write_still_image};
use kino_render_gpu::look::{
    BoardRowInput, CheckProxyManager, CropRect, LookCanvas, LookTile, POSTER_CACHE_BYTES,
    POSTER_SAMPLES, POSTER_WIDTH, PosterGenerator, ReviewEntry, TILE_LONG_EDGE, ZOOM_EDGE,
    ZoomGridSpec, build_review_thumb, changed_pixels, compose_board_image, compose_review_pages,
    compose_sheet, compose_strip, compose_zoom, even_times, middle_times, render_single_frame,
    sheet_times, tile_size,
};
use kino_render_gpu::shot_detect::{ShotDetectionOptions, StreamingShotDetector};
use kino_render_gpu::{CompositorFrameRenderer, FfmpegPipeConfig, RenderError, RenderFrameOptions};
use kino_schema::{Document, LayerType, Scene};
use kino_store::{AgentCodes, AgentState, CHECK_PROXY_LIMIT_BYTES, CachePruner};
use serde_json::{Value, json};

use crate::AgentService;
use crate::look_frames::{FRAME_MODES, LookAt, Looked, earlier_look};
use crate::reactions::reactions_at_time;
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// Every `look` mode this app has.
pub const LOOK_MODES: [&str; 28] = [
    "sheet",
    "frame",
    "frames",
    "zoom",
    "strip",
    "compare",
    "changed",
    "variants",
    "source",
    "board",
    "review",
    "filmstrip",
    "motion",
    "grid",
    "safe",
    "alpha",
    "bounds",
    "palette",
    "audio",
    "shots",
    "poster",
    "proxy",
    "viewer",
    "critique",
    "reference",
    "versus",
    "try",
    "heroes",
];

pub(crate) fn resolve_project_id(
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

/// The scene asked for by name or code, else the one the agent works on, else the first.
pub(crate) fn select_scene<'a>(
    doc: &'a Document,
    codes: &AgentCodes,
    state: &AgentState,
    input: &Value,
) -> Result<&'a Scene, AgentError> {
    let asked = ["scene", "sceneId"].iter().find_map(|key| {
        input[*key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let wanted = match asked {
        Some(raw) => Some(
            RefResolver::new(doc, codes)
                .resolve(raw, RefKind::Scene)
                .map_err(|e| AgentError::NotFound(e.message))?,
        ),
        None => state
            .extra
            .get("focus")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    };
    doc.scenes
        .iter()
        .find(|scene| Some(&scene.id) == wanted.as_ref())
        .or_else(|| doc.scenes.first())
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

/// Render a list of `(time_secs)` samples using `GpuCompositor`.
pub(crate) fn render_times(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    times: &[f64],
    long_edge: u32,
    transparent: bool,
) -> Result<(Vec<RgbaFrameBuffer>, u32, u32), RenderError> {
    let (w, h, _) = tile_size(scene.width, scene.height, long_edge);
    let opts = RenderFrameOptions {
        fps: doc.fps.map(|r| r.as_f64()).unwrap_or(30.0),
        transparent_background: transparent,
        ..RenderFrameOptions::default()
    };

    let mut comp = media.compositor(doc)?;
    let mut renderer =
        CompositorFrameRenderer::new(&mut comp, doc, scene.id.clone(), opts, Some(media));
    let frames = times
        .iter()
        .map(|&t| render_single_frame(&mut renderer, t, scene.width, scene.height, long_edge))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((frames, w, h))
}

/// What the app shows for a sound or video reference: its real waveform, tempo and beats.
#[derive(Debug, Clone, PartialEq)]
pub struct HeardMedia {
    pub duration: f64,
    /// Peaks in `0.0..=1.0`, at most 160.
    pub peaks: Vec<f32>,
    pub bpm: Option<f64>,
    /// Beat times as a share of the duration (`0.0..=1.0`).
    pub beats: Vec<f32>,
}

/// Decodes one media file and measures its waveform, tempo and beats. A media file never
/// changes under its id, so the last 16 answers are kept by id. `None`: no such file, or
/// no sound in it.
pub async fn hear_media(svc: &AgentService, media_id: &str) -> Option<HeardMedia> {
    static HEARD: std::sync::Mutex<Vec<(String, HeardMedia)>> = std::sync::Mutex::new(Vec::new());
    if let Some((_, kept)) = HEARD.lock().ok()?.iter().find(|(id, _)| id == media_id) {
        return Some(kept.clone());
    }
    let path = svc.media().media_path(media_id);
    if !kino_store::is_valid_media_id(media_id) || !path.is_file() {
        return None;
    }
    let heard = tokio::task::spawn_blocking(move || {
        let stereo = decode_file(&path, Some(22_050)).ok()?;
        let rate = f64::from(stereo.sample_rate.max(1));
        let duration = stereo.left.len() as f64 / rate;
        if duration <= 0.0 {
            return None;
        }
        let mono: Vec<f32> = stereo
            .left
            .iter()
            .zip(&stereo.right)
            .map(|(l, r)| (l + r) * 0.5)
            .collect();
        let peaks = kino_audio::extract_waveform_peaks(&stereo, 8, 160).peaks;
        let beats = kino_audio_plan::beats::analyze_beats(&mono, rate);
        Some(HeardMedia {
            duration,
            peaks,
            bpm: beats.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0),
            beats: beats
                .beats
                .iter()
                .map(|t| (t / duration).clamp(0.0, 1.0) as f32)
                .collect(),
        })
    })
    .await
    .ok()??;
    if let Ok(mut kept) = HEARD.lock() {
        if kept.len() >= 16 {
            kept.remove(0);
        }
        kept.push((media_id.to_string(), heard.clone()));
    }
    Some(heard)
}

/// The picture of a video in the app's videos list: one 320 px JPEG per project revision in
/// the posters cache (16 MiB, oldest files deleted first). The cached file is returned when
/// it exists, so only the first request for a revision renders. The render runs on its own
/// low-priority thread, because the list asks in the background while the person looks at
/// it. `None`: the project has no scene, or every sampled frame is blank.
pub async fn list_poster(
    svc: &AgentService,
    project_id: &str,
) -> Result<Option<PathBuf>, AgentError> {
    // The cache file name keeps 80 characters: a longer id could share a file with another.
    if project_id.len() > 60 {
        return Ok(None);
    }
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let pruner = CachePruner::new(&svc.config().data_dir);
    let generator = PosterGenerator::new(pruner.posters_dir(), POSTER_CACHE_BYTES);
    let key = format!("list-r{}-{project_id}", entry.revision);
    let cached = generator.poster_path(&key);
    if std::fs::metadata(&cached).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Ok(Some(cached));
    }
    let doc = Arc::clone(&entry.document);
    let Some(scene) = doc.scenes.first().cloned() else {
        return Ok(None);
    };
    let media = StageMedia::new(svc.media());
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("kino-list-poster".to_string())
        .spawn(move || {
            lower_thread_priority();
            let times = middle_times(scene.duration.max(0.1), POSTER_SAMPLES);
            let made = render_times(&media, &doc, &scene, &times, POSTER_WIDTH, false)
                .and_then(|(frames, ..)| {
                    let candidates: Vec<(f64, RgbaFrameBuffer)> =
                        times.iter().copied().zip(frames).collect();
                    generator.make_from_frames(&key, &candidates)
                })
                .map_err(AgentError::from);
            let _ = tx.send(made);
        })
        .map_err(|e| AgentError::Internal(format!("poster thread failed to start: {e}")))?;
    rx.await
        .map_err(|e| AgentError::Internal(format!("poster worker failed: {e}")))?
}

/// Background pictures must not compete with the preview or an export for the fast cores.
fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes the scheduling class of the calling thread only.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// High enough that small text stays readable; keeps sheets of footage from growing like PNG.
const LOOK_JPEG_QUALITY: u8 = 85;

pub(crate) fn cache_picture(
    data_dir: &Path,
    project_id: &str,
    mode: &str,
    rev: u64,
    frame: &RgbaFrameBuffer,
) -> Result<PathBuf, AgentError> {
    let pruner = CachePruner::new(data_dir);
    let dir = pruner.look_dir().join(project_id);
    let stamp = Utc::now().timestamp_millis();
    let path = dir.join(format!("{mode}-r{rev}-{stamp}.jpg"));
    write_still_image(frame, &path, Some(LOOK_JPEG_QUALITY))?;
    let _ = pruner.prune_look(None, None, stamp.max(0) as u64);
    Ok(path)
}

fn normalize_mode(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "sheet" | "contact" => "sheet",
        "frame" | "still" => "frame",
        "frames" => "frames",
        "zoom" | "crop" => "zoom",
        "strip" => "strip",
        "compare" | "diff" => "compare",
        "changed" => "changed",
        "variants" => "variants",
        "source" => "source",
        "board" | "storyboard" => "board",
        "review" => "review",
        "filmstrip" => "filmstrip",
        "motion" => "motion",
        "grid" => "grid",
        "safe" | "safe-area" => "safe",
        "alpha" | "matte" => "alpha",
        "bounds" | "boxes" => "bounds",
        "palette" | "colors" => "palette",
        "audio" | "waveform" => "audio",
        "shots" | "cuts" => "shots",
        "poster" | "thumb" => "poster",
        "proxy" => "proxy",
        _ => raw.trim(),
    }
}

/// Run one `look` mode and write bounded preview images under `data_dir`.
pub async fn handle_look(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_mode = input.get("mode").and_then(Value::as_str).unwrap_or("sheet");
    let mode = normalize_mode(raw_mode);
    if !LOOK_MODES.contains(&mode) {
        return Err(AgentError::InvalidInput(format!(
            "Unknown look mode \"{raw_mode}\". Valid modes: {}.",
            LOOK_MODES.join(", ")
        )));
    }

    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let rev = entry.revision;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let scene = select_scene(&doc, &codes, &state, input)?.clone();
    let data_dir = svc.config().data_dir.clone();

    if mode == "proxy" {
        return mode_proxy(svc, &scene, input, &data_dir).await;
    }
    if mode == "viewer" || mode == "critique" {
        let packet = crate::viewer::PacketLook {
            svc,
            project_id: &project_id,
            rev,
            doc,
            scene,
            codes,
            state,
            input,
        };
        return if mode == "viewer" {
            Box::pin(crate::viewer::look_viewer(packet)).await
        } else {
            Box::pin(crate::critique::look_critique(packet)).await
        };
    }
    if mode == "reference" || mode == "versus" {
        let mut answer = if mode == "reference" {
            Box::pin(crate::references::look_reference(
                svc,
                &project_id,
                rev,
                &state,
                input,
            ))
            .await?
        } else {
            let look = crate::references::VersusLook {
                svc,
                project_id: &project_id,
                rev,
                doc,
                scene,
                state: &state,
            };
            let answer = Box::pin(crate::references::look_versus(look)).await?;
            crate::references::record_versus(svc, &project_id, rev).await?;
            answer
        };
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "try" {
        let mut answer = Box::pin(crate::try_clips::look_try(
            svc,
            &project_id,
            rev,
            &state,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "heroes" {
        let mut answer = Box::pin(crate::heroes::look_heroes(
            svc,
            &project_id,
            rev,
            &doc,
            &state,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "audio" {
        let mut answer = mode_audio(svc, &project_id, rev, &scene, &data_dir).await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }

    let asked = input["scene"].is_string() || input["sceneId"].is_string();
    let older_rev = match mode {
        "compare" => input["rev"].as_u64(),
        "changed" => earlier_look(&state, &doc, &scene, asked)
            .and_then(|(_, look)| look["rev"].as_u64())
            .filter(|seen| *seen != rev),
        _ => None,
    };
    let older = match older_rev {
        Some(older) => svc.store().get_project_revision(&project_id, older).await?,
        None => None,
    };

    // The heroes lines (kept moments only, never a measure): look source of every clip lists the
    // candidates, page 1 of the board says where the picks are in the edit.
    let every_clip = mode == "source" && !input["layer"].is_string();
    let board_first = mode == "board" && input["page"].as_u64().unwrap_or(1) == 1;
    let records = if mode == "source" || board_first {
        svc.media().read_all_records()?
    } else {
        Vec::new()
    };
    let heroes = if every_clip || board_first {
        let lines = crate::heroes::heroes_lines(svc, &doc, &state, &records, board_first);
        Box::pin(lines).await
    } else {
        Vec::new()
    };

    let input_owned = input.clone();
    let mode_str = mode.to_string();
    let pid_owned = project_id.clone();

    let media = StageMedia::new(svc.media());
    let (answer, seen) = tokio::task::spawn_blocking(move || {
        let mode = mode_str.as_str();
        let looked = if FRAME_MODES.contains(&mode) {
            LookAt {
                media: &media,
                data_dir: &data_dir,
                project_id: &pid_owned,
                doc: &doc,
                rev,
                scene: &scene,
                codes: &codes,
                state: &state,
                input: &input_owned,
                older: older.as_ref(),
                records: &records,
                heroes: &heroes,
            }
            .run(mode)?
        } else {
            let mut answer = run_visual_look(
                &media,
                &data_dir,
                &pid_owned,
                rev,
                &doc,
                &scene,
                mode,
                &input_owned,
                &state,
            )?;
            if mode == "board" && !heroes.is_empty() {
                answer.text = format!("{}\n{}", answer.text, heroes.join("\n"));
            }
            Looked { answer, seen: None }
        };
        let Looked { mut answer, seen } = looked;
        attach_pictures(&mut answer, &input_owned)?;
        let missing = media.problems();
        if !missing.is_empty() {
            answer.text = format!("{}\nNot drawn: {}.", answer.text, missing.join("; "));
        }
        Ok::<_, AgentError>((answer, seen))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))??;

    if let Some(seen) = seen {
        // When it looked, so the app can show which turn rendered these frames.
        let mut value = seen.value;
        value["at"] = json!(Utc::now().timestamp_millis());
        svc.agent_state()
            .update(&project_id, |draft| {
                draft.extra.insert("lastLook".to_string(), json!(seen.key));
                draft.looks.insert(seen.key, value);
            })
            .await?;
    }
    Ok(answer)
}

/// Put the saved pictures in the answer, so an agent sees them without reading a file.
/// `inline: false` (the `kino` command) says where they are instead.
pub(crate) fn attach_pictures(answer: &mut ToolResponse, input: &Value) -> Result<(), AgentError> {
    let inline = input.get("inline").and_then(Value::as_bool) != Some(false);
    let saved = match answer.data.get("pages").and_then(Value::as_array) {
        Some(pages) => pages.clone(),
        None => answer.data.get("path").cloned().into_iter().collect(),
    };
    let mut images = Vec::with_capacity(saved.len());
    for path in saved.iter().filter_map(Value::as_str) {
        let mut image = json!({ "path": path, "mime": "image/jpeg" });
        if inline {
            let data = base64::engine::general_purpose::STANDARD.encode(fs::read(path)?);
            image["data"] = Value::String(data);
        } else if !answer.text.contains(path) {
            answer.text.push_str(&format!("\nimage {path}"));
        }
        images.push(image);
    }
    if !images.is_empty() {
        answer.data["images"] = Value::Array(images);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_visual_look(
    media: &StageMedia,
    data_dir: &Path,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    mode: &str,
    input: &Value,
    state: &AgentState,
) -> Result<ToolResponse, AgentError> {
    let dur = scene.duration.max(0.1);
    let at = input
        .get("t")
        .or_else(|| input.get("at"))
        .or_else(|| input.get("time"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, dur);

    match mode {
        "grid" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], ZOOM_EDGE, false)?;
            let frame = &frames[0];
            let whole = CropRect {
                x: 0,
                y: 0,
                width: frame.width,
                height: frame.height,
            };
            let cells = |key| input.get(key).and_then(Value::as_u64).unwrap_or(6) as usize;
            let grid = ZoomGridSpec {
                columns: cells("columns"),
                rows: cells("rows"),
            };
            let img = compose_zoom(frame, whole, ZOOM_EDGE, Some(grid))?;
            let path = cache_picture(data_dir, project_id, mode, rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": mode,
                    "at": at,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!("grid at {at:.2}s ({}x{})", img.width, img.height),
            ))
        }
        "filmstrip" => {
            let number = |key| input.get(key).and_then(Value::as_f64);
            let count = input.get("count").and_then(Value::as_u64).unwrap_or(8);
            let from = number("from").unwrap_or(0.0).clamp(0.0, dur);
            let to = number("to").unwrap_or(dur).clamp(from, dur);
            let times = even_times(from, to, count.clamp(2, 16) as usize);
            let (frames, w, h) = render_times(media, doc, scene, &times, TILE_LONG_EDGE, false)?;
            let tiles: Vec<LookTile> = frames
                .into_iter()
                .zip(&times)
                .map(|(frame, t)| LookTile {
                    frame,
                    label: format!("{t:.2}s"),
                    crop: None,
                })
                .collect();
            let img = compose_strip(&tiles, w, h)?;
            let path = cache_picture(data_dir, project_id, mode, rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": mode,
                    "times": times,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!("filmstrip: {} frames, {from:.2}-{to:.2}s", times.len()),
            ))
        }
        "board" => {
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(4)
                .clamp(1, 8);
            let times = sheet_times(dur, count);
            let (frames, _, _) = render_times(media, doc, scene, &times, 320, false)?;
            let rows: Vec<BoardRowInput> = frames
                .into_iter()
                .zip(times.iter())
                .enumerate()
                .map(|(idx, (frame, t))| BoardRowInput {
                    header: format!("Shot {} @ {:.2}s ({})", idx + 1, t, scene.name),
                    source_frame: None,
                    no_footage_note: Some("generated canvas".to_string()),
                    still_frame: frame,
                    quad_pct: None,
                    boxes: Vec::new(),
                    eyes: None,
                    covered: None,
                    lines: vec![
                        (
                            format!(
                                "Scene: {} ({:.0}x{:.0})",
                                scene.name, scene.width, scene.height
                            ),
                            "line".to_string(),
                        ),
                        (format!("Layers: {}", scene.layers.len()), "why".to_string()),
                    ],
                })
                .collect();
            let img = compose_board_image(&rows)?;
            let path = cache_picture(data_dir, project_id, "board", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "board",
                    "rows": rows.len(),
                    "times": times,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!(
                    "Storyboard ({} rows) saved to {}",
                    rows.len(),
                    path.display()
                ),
            ))
        }
        "review" => {
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(6)
                .clamp(1, 12);
            let times = sheet_times(dur, count);
            let (frames, _, _) = render_times(media, doc, scene, &times, 640, false)?;
            let mut entries = Vec::with_capacity(frames.len());
            let mut digests = Vec::with_capacity(frames.len());
            for (frame, &t) in frames.into_iter().zip(times.iter()) {
                let (_, digest) = build_review_thumb(&frame)?;
                digests.push(digest);
                let notes = reactions_at_time(state, &scene.id, t, 1.0);
                entries.push(ReviewEntry {
                    time: t,
                    label: format!("{:.2}s {}", t, scene.name),
                    notes,
                    frame,
                });
            }
            let pages = compose_review_pages(&entries, scene.width, scene.height, 640, 2)?;
            let mut paths = Vec::with_capacity(pages.len());
            for (idx, page) in pages.iter().enumerate() {
                paths.push(cache_picture(
                    data_dir,
                    project_id,
                    &format!("review-p{}", idx + 1),
                    rev,
                    page,
                )?);
            }
            Ok(ToolResponse::ok(
                json!({
                    "mode": "review",
                    "pages": paths,
                    "times": times,
                    "digests": digests,
                }),
                format!(
                    "Review grid ({} page(s), {} frames) saved to {}",
                    paths.len(),
                    times.len(),
                    paths
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ))
        }
        "motion" => {
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(8)
                .clamp(2, 16);
            let times = even_times(0.0, dur, count);
            let (frames, w, h) = render_times(media, doc, scene, &times, TILE_LONG_EDGE, false)?;
            let total_px = (w as usize * h as usize).max(1) as f64;
            let mut deltas = Vec::new();
            let mut tiles = Vec::new();
            for i in 0..frames.len() {
                let pct = if i == 0 {
                    0.0
                } else {
                    (changed_pixels(&frames[i - 1], &frames[i]) as f64 / total_px) * 100.0
                };
                deltas.push(json!({
                    "time": times[i],
                    "deltaPercent": (pct * 100.0).round() / 100.0,
                }));
                tiles.push(LookTile {
                    frame: frames[i].clone(),
                    label: format!("{:.2}s {:+.0}%", times[i], pct),
                    crop: None,
                });
            }
            let img = compose_strip(&tiles, w, h)?;
            let path = cache_picture(data_dir, project_id, "motion", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "motion",
                    "deltas": deltas,
                    "path": path,
                }),
                format!(
                    "Motion strip ({} samples) saved to {}",
                    times.len(),
                    path.display()
                ),
            ))
        }
        "safe" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, false)?;
            let frame = &frames[0];
            let mut canvas = LookCanvas::dark(frame.width, frame.height)?;
            canvas.draw_rgba(frame, None, 0, 0, frame.width, frame.height)?;
            let area = safe_area(f64::from(frame.width), f64::from(frame.height));
            // Action-safe 95% box (cyan) and title/social safe box (yellow).
            let ax = frame.width as f32 * 0.025;
            let ay = frame.height as f32 * 0.025;
            canvas.stroke_rect(
                ax,
                ay,
                frame.width as f32 * 0.95,
                frame.height as f32 * 0.95,
                2.0,
                [0x2e, 0xc4, 0xb6, 0xff],
            );
            canvas.stroke_rect(
                area.x as f32,
                area.y as f32,
                area.width as f32,
                area.height as f32,
                2.0,
                [0xff, 0xd2, 0x3f, 0xff],
            );
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "safe", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "safe",
                    "at": at,
                    "safeRect": { "x": area.x, "y": area.y, "width": area.width, "height": area.height },
                    "path": path,
                }),
                format!(
                    "Safe-area overlay at {:.2}s saved to {}",
                    at,
                    path.display()
                ),
            ))
        }
        "alpha" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, true)?;
            let src = &frames[0];
            let mut out = vec![0u8; src.data.len()];
            let mut opaque_px = 0usize;
            for (in_px, out_px) in src
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<4>().0.iter_mut())
            {
                let a = in_px[3];
                if a > 0 {
                    opaque_px += 1;
                }
                *out_px = [a, a, a, 255];
            }
            let alpha_img = RgbaFrameBuffer::new(src.width, src.height, out)?;
            let path = cache_picture(data_dir, project_id, "alpha", rev, &alpha_img)?;
            let total = (src.width as usize * src.height as usize).max(1);
            let coverage = (opaque_px as f64 / total as f64) * 100.0;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "alpha",
                    "at": at,
                    "opaquePercent": (coverage * 100.0).round() / 100.0,
                    "path": path,
                }),
                format!(
                    "Alpha matte at {:.2}s ({:.1}% non-transparent) saved to {}",
                    at,
                    coverage,
                    path.display()
                ),
            ))
        }
        "bounds" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, false)?;
            let frame = &frames[0];
            let sx = frame.width as f32 / scene.width.max(1.0) as f32;
            let sy = frame.height as f32 / scene.height.max(1.0) as f32;
            let evaluated = evaluate_scene(scene, at).unwrap_or_else(|_| scene.clone());
            let mut canvas = LookCanvas::dark(frame.width, frame.height)?;
            canvas.draw_rgba(frame, None, 0, 0, frame.width, frame.height)?;
            let mut boxes = Vec::new();
            for (idx, layer) in evaluated.layers.iter().enumerate() {
                if !layer.visible || layer.opacity <= 0.01 {
                    continue;
                }
                let x = (layer.x as f32) * sx;
                let y = (layer.y as f32) * sy;
                let w = (layer.width as f32 * layer.scale_x as f32).abs() * sx;
                let h = (layer.height as f32 * layer.scale_y as f32).abs() * sy;
                canvas.stroke_rect(x, y, w.max(2.0), h.max(2.0), 1.5, [0xff, 0xd2, 0x3f, 0xff]);
                let tag = format!("L{}", idx + 1);
                canvas.draw_text(
                    &tag,
                    x.max(2.0) as i32 + 2,
                    y.max(2.0) as i32 + 2,
                    1,
                    [0xff, 0xd2, 0x3f, 0xff],
                );
                boxes.push(json!({
                    "id": layer.id,
                    "name": layer.name,
                    "x": layer.x,
                    "y": layer.y,
                    "width": layer.width,
                    "height": layer.height,
                }));
            }
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "bounds", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "bounds",
                    "at": at,
                    "boxes": boxes,
                    "path": path,
                }),
                format!(
                    "Layer bounds ({} visible) at {:.2}s saved to {}",
                    boxes.len(),
                    at,
                    path.display()
                ),
            ))
        }
        "palette" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 320, false)?;
            let swatches = extract_palette(&frames[0], 6);
            let sw_w = 96u32;
            let sw_h = 84u32;
            let total_w = (swatches.len().max(1) as u32) * sw_w;
            let mut canvas = LookCanvas::dark(total_w, sw_h)?;
            for (i, (hex, rgb, share)) in swatches.iter().enumerate() {
                let x = i as u32 * sw_w;
                canvas.fill_rect(
                    x as f32,
                    0.0,
                    sw_w as f32,
                    56.0,
                    [rgb[0], rgb[1], rgb[2], 255],
                );
                canvas.draw_text(hex, x as i32 + 6, 60, 1, [0xff, 0xff, 0xff, 0xff]);
                canvas.draw_text(
                    &format!("{:.0}%", share * 100.0),
                    x as i32 + 6,
                    72,
                    1,
                    [0xb8, 0xbc, 0xc4, 0xff],
                );
            }
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "palette", rev, &img)?;
            let colors: Vec<Value> = swatches
                .iter()
                .map(|(hex, _, share)| json!({ "hex": hex, "share": (share * 1000.0).round() / 1000.0 }))
                .collect();
            Ok(ToolResponse::ok(
                json!({
                    "mode": "palette",
                    "at": at,
                    "colors": colors,
                    "path": path,
                }),
                format!(
                    "Extracted {} palette color(s) at {:.2}s -> {}",
                    colors.len(),
                    at,
                    path.display()
                ),
            ))
        }
        "shots" => {
            let sample_n = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(16)
                .clamp(4, 32);
            let times = even_times(0.0, dur, sample_n);
            let (frames, w, h) = render_times(media, doc, scene, &times, 160, false)?;
            let mut det = StreamingShotDetector::new(sample_n);
            for (frame, &t) in frames.iter().zip(times.iter()) {
                let _ = det.push_rgba_frame(t, &frame.data, frame.width, frame.height);
            }
            let result = det.finish(ShotDetectionOptions {
                duration: Some(dur),
                ..ShotDetectionOptions::default()
            })?;
            let mut tiles: Vec<LookTile> = result
                .shots
                .iter()
                .take(8)
                .enumerate()
                .map(|(idx, s)| {
                    let mid = (s.start + s.end) * 0.5;
                    let nearest = times
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| ((*a - mid).abs()).total_cmp(&((*b - mid).abs())))
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    LookTile {
                        frame: frames[nearest].clone(),
                        label: format!("S{} {:.1}-{:.1}s", idx + 1, s.start, s.end),
                        crop: None,
                    }
                })
                .collect();
            if tiles.is_empty() && !frames.is_empty() {
                tiles.push(LookTile {
                    frame: frames[0].clone(),
                    label: "S1 0.0s".to_string(),
                    crop: None,
                });
            }
            let sheet = compose_sheet(&tiles, 4, w, h)?;
            let path = cache_picture(data_dir, project_id, "shots", rev, &sheet)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "shots",
                    "shotCount": result.shots.len(),
                    "shots": result.shots,
                    "path": path,
                }),
                format!(
                    "Detected {} shot(s); overview saved to {}",
                    result.shots.len(),
                    path.display()
                ),
            ))
        }
        "poster" => {
            let times = middle_times(dur, POSTER_SAMPLES);
            let (frames, _, _) = render_times(media, doc, scene, &times, 320, false)?;
            let candidates: Vec<(f64, RgbaFrameBuffer)> =
                times.iter().copied().zip(frames).collect();
            let pruner = CachePruner::new(data_dir);
            let generator = PosterGenerator::new(pruner.posters_dir(), POSTER_CACHE_BYTES);
            let key = format!("{project_id}-{}-r{rev}", scene.id);
            let poster_path = generator.make_from_frames(&key, &candidates)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "poster",
                    "path": poster_path,
                    "times": times,
                }),
                match &poster_path {
                    Some(p) => format!("Poster saved to {}", p.display()),
                    None => "Could not generate a poster frame.".to_string(),
                },
            ))
        }
        _ => Err(AgentError::InvalidInput(format!(
            "Unsupported look mode \"{mode}\"."
        ))),
    }
}

fn extract_palette(frame: &RgbaFrameBuffer, count: usize) -> Vec<(String, [u8; 3], f64)> {
    let mut buckets: HashMap<(u8, u8, u8), usize> = HashMap::new();
    let mut total = 0usize;
    for px in frame.data.as_chunks::<4>().0.iter() {
        if px[3] < 16 {
            continue;
        }
        // Quantize to 5-bit buckets (step 16) for stable dominant clusters.
        let r = (px[0] / 16) * 16 + 8;
        let g = (px[1] / 16) * 16 + 8;
        let b = (px[2] / 16) * 16 + 8;
        *buckets.entry((r, g, b)).or_insert(0) += 1;
        total += 1;
    }
    let denom = total.max(1) as f64;
    let mut sorted: Vec<((u8, u8, u8), usize)> = buckets.into_iter().collect();
    sorted.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    sorted
        .into_iter()
        .take(count)
        .map(|((r, g, b), n)| {
            (
                format!("#{r:02x}{g:02x}{b:02x}"),
                [r, g, b],
                n as f64 / denom,
            )
        })
        .collect()
}

async fn mode_audio(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    scene: &Scene,
    data_dir: &Path,
) -> Result<ToolResponse, AgentError> {
    let audio_layers: Vec<&kino_schema::Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            matches!(l.layer_type, LayerType::Audio | LayerType::Video) && !l.src.is_empty()
        })
        .collect();

    let mut peaks: Vec<f32> = Vec::new();
    let mut source_label = "no audio tracks".to_string();
    for layer in &audio_layers {
        let candidate = resolve_media_file(svc, &layer.src);
        if let Some(file_path) = candidate
            && let Ok(stereo) = decode_file(&file_path, Some(48_000))
        {
            let sidecar = extract_waveform_peaks_default(&stereo);
            peaks = sidecar.peaks;
            source_label = layer.name.clone();
            break;
        }
    }

    let w = 640u32;
    let h = 160u32;
    let mut canvas = LookCanvas::dark(w, h)?;
    let mid = h as f32 * 0.5;
    canvas.stroke_line(0.0, mid, w as f32, mid, 1.0, [0x2a, 0x2d, 0x33, 0xff], None);
    if !peaks.is_empty() {
        let cols = (w as usize).saturating_sub(16).max(1);
        for x in 0..cols {
            let idx = (x * peaks.len()) / cols;
            let amp = peaks[idx].clamp(0.0, 1.0);
            let half = (amp * (mid - 16.0)).max(1.0);
            let px = (x + 8) as f32;
            canvas.stroke_line(
                px,
                mid - half,
                px,
                mid + half,
                1.0,
                [0x2e, 0xc4, 0xb6, 0xff],
                None,
            );
        }
    }
    canvas.draw_text(
        &format!("Audio waveform: {source_label} ({} peaks)", peaks.len()),
        8,
        8,
        1,
        [0xff, 0xff, 0xff, 0xff],
    );
    let img = canvas.into_rgba();
    let path = cache_picture(data_dir, project_id, "waveform", rev, &img)?;

    Ok(ToolResponse::ok(
        json!({
            "mode": "audio",
            "audioLayers": audio_layers.len(),
            "peakCount": peaks.len(),
            "source": source_label,
            "path": path,
        }),
        format!(
            "Audio waveform ({} layer(s), {} peaks) saved to {}",
            audio_layers.len(),
            peaks.len(),
            path.display()
        ),
    ))
}

async fn mode_proxy(
    svc: &AgentService,
    scene: &Scene,
    input: &Value,
    data_dir: &Path,
) -> Result<ToolResponse, AgentError> {
    let media_src = input
        .get("media")
        .or_else(|| input.get("src"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| {
            scene
                .layers
                .iter()
                .find(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
                .map(|l| l.src.clone())
        });

    let Some(src) = media_src else {
        return Ok(ToolResponse::ok(
            json!({ "mode": "proxy", "proxy": null }),
            "No video layer found in scene to build a proxy for.".to_string(),
        ));
    };

    let Some(video_path) = resolve_media_file(svc, &src) else {
        return Err(AgentError::NotFound(format!(
            "Could not locate media file for \"{src}\"."
        )));
    };

    let pruner = CachePruner::new(data_dir);
    let cache_dir = pruner.check_proxy_dir();
    let video_clone = video_path.clone();
    let proxy = tokio::task::spawn_blocking(move || {
        let mut mgr = CheckProxyManager::new(cache_dir, CHECK_PROXY_LIMIT_BYTES);
        let cfg = FfmpegPipeConfig::default();
        mgr.make_proxy(&cfg, &video_clone)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("proxy task failed: {e}")))??;

    Ok(ToolResponse::ok(
        json!({
            "mode": "proxy",
            "source": video_path,
            "proxy": proxy,
        }),
        match &proxy {
            Some(p) => format!("480px check proxy ready at {}", p.display()),
            None => "Source video is already small or ineligible for proxy generation.".to_string(),
        },
    ))
}

fn resolve_media_file(svc: &AgentService, src: &str) -> Option<PathBuf> {
    if let Some(parsed) = kino_store::parse_media_source(src) {
        let p = svc.media().media_path(&parsed.id);
        if p.is_file() {
            return Some(p);
        }
    }
    let direct = PathBuf::from(src);
    if direct.is_file() {
        return Some(direct);
    }
    None
}
