//! `look` verb handler covering all 18 visual & audio inspection modes:
//! `sheet`, `frame`, `zoom`, `strip`, `compare`/`diff`, `board`, `review`, `filmstrip`,
//! `motion`, `grid`, `safe`, `alpha`, `bounds`, `palette`, `audio`/`waveform`, `shots`,
//! `poster`, and `proxy`.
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
    BoardRowInput, CheckProxyManager, ComparisonPair, CropRect, LookCanvas, LookTile,
    POSTER_CACHE_BYTES, POSTER_SAMPLES, POSTER_WIDTH, PosterGenerator, ReviewEntry, SHEET_FRAMES,
    STRIP_TILES, TILE_LONG_EDGE, VERSUS_EDGE, ZOOM_EDGE, ZoomGridSpec, build_review_thumb,
    changed_pixels, compose_board_image, compose_review_pages, compose_sheet, compose_strip,
    compose_zoom, even_times, middle_times, render_single_frame, sheet_times, tile_size,
};
use kino_render_gpu::shot_detect::{ShotDetectionOptions, StreamingShotDetector};
use kino_render_gpu::{CompositorFrameRenderer, FfmpegPipeConfig, RenderError, RenderFrameOptions};
use kino_schema::{Document, LayerType, Scene};
use kino_store::{CHECK_PROXY_LIMIT_BYTES, CachePruner};
use serde_json::{Value, json};

use crate::AgentService;
use crate::reactions::reactions_at_time;
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// All 18 canonical `look` modes.
pub const LOOK_MODES: [&str; 18] = [
    "sheet",
    "frame",
    "zoom",
    "strip",
    "compare",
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
];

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
        if let Some(rest) = wanted.strip_prefix('s')
            && let Ok(idx) = rest.parse::<usize>()
            && idx >= 1
            && idx <= doc.scenes.len()
        {
            return Ok(&doc.scenes[idx - 1]);
        }
        return Err(AgentError::NotFound(format!(
            "Scene \"{wanted}\" not found."
        )));
    }
    doc.scenes
        .first()
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

/// Render a list of `(time_secs)` samples using `GpuCompositor`.
fn render_times(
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

fn cache_picture(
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
        "zoom" | "crop" => "zoom",
        "strip" => "strip",
        "compare" | "diff" | "versus" => "compare",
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

/// Dispatch all 18 `look` modes and write bounded preview images under `data_dir`.
pub async fn handle_look(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_mode = input.get("mode").and_then(Value::as_str).unwrap_or("sheet");
    let mode = normalize_mode(raw_mode);
    let is_diff = raw_mode.eq_ignore_ascii_case("diff");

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
    let scene = select_scene(&doc, input)?.clone();
    let data_dir = svc.config().data_dir.clone();

    if mode == "proxy" {
        return mode_proxy(svc, &scene, input, &data_dir).await;
    }
    if mode == "audio" {
        let mut answer = mode_audio(svc, &project_id, rev, &scene, &data_dir).await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }

    let state = if mode == "review" {
        Some(svc.agent_state().read(&project_id).await?)
    } else {
        None
    };

    let input_owned = input.clone();
    let mode_str = mode.to_string();
    let pid_owned = project_id.clone();

    let media = StageMedia::new(svc.media());
    tokio::task::spawn_blocking(move || {
        let mut answer = run_visual_look(
            &media,
            &data_dir,
            &pid_owned,
            rev,
            &doc,
            &scene,
            &mode_str,
            is_diff,
            &input_owned,
            state.as_ref(),
        )?;
        attach_pictures(&mut answer, &input_owned)?;
        let missing = media.problems();
        if !missing.is_empty() {
            answer.text = format!("{}\nNot drawn: {}.", answer.text, missing.join("; "));
        }
        Ok(answer)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))?
}

/// Put the saved pictures in the answer, so an agent sees them without reading a file.
/// `inline: false` (the `kino` command) leaves only where they are.
fn attach_pictures(answer: &mut ToolResponse, input: &Value) -> Result<(), AgentError> {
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
    is_diff: bool,
    input: &Value,
    state: Option<&kino_store::AgentState>,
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
        "sheet" => {
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(SHEET_FRAMES)
                .clamp(1, 24);
            let cols = input
                .get("columns")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(4)
                .clamp(1, 6);
            let times = sheet_times(dur, count);
            let (frames, w, h) = render_times(media, doc, scene, &times, TILE_LONG_EDGE, false)?;
            let tiles: Vec<LookTile> = frames
                .into_iter()
                .zip(times.iter())
                .map(|(frame, t)| LookTile {
                    frame,
                    label: format!("{t:.2}s"),
                    crop: None,
                })
                .collect();
            let img = compose_sheet(&tiles, cols, w, h)?;
            let path = cache_picture(data_dir, project_id, "sheet", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "sheet",
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                    "times": times,
                }),
                format!(
                    "Contact sheet ({} frames, {}x{}) saved to {}",
                    times.len(),
                    img.width,
                    img.height,
                    path.display()
                ),
            ))
        }
        "frame" => {
            let edge = input
                .get("size")
                .or_else(|| input.get("longEdge"))
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(ZOOM_EDGE)
                .clamp(128, 2048);
            let (frames, _, _) = render_times(media, doc, scene, &[at], edge, false)?;
            let img = &frames[0];
            let path = cache_picture(data_dir, project_id, "frame", rev, img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "frame",
                    "at": at,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!(
                    "Frame at {:.2}s ({}x{}) saved to {}",
                    at,
                    img.width,
                    img.height,
                    path.display()
                ),
            ))
        }
        "zoom" | "grid" => {
            let edge = input
                .get("size")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(ZOOM_EDGE)
                .clamp(256, 2048);
            let (frames, _, _) = render_times(media, doc, scene, &[at], edge, false)?;
            let frame = &frames[0];
            let crop = if mode == "grid" {
                CropRect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                }
            } else {
                let cx = input
                    .get("x")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.25)
                    .clamp(0.0, 0.95);
                let cy = input
                    .get("y")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.25)
                    .clamp(0.0, 0.95);
                let cw = input
                    .get("w")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5)
                    .clamp(0.05, 1.0 - cx);
                let ch = input
                    .get("h")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5)
                    .clamp(0.05, 1.0 - cy);
                CropRect {
                    x: (cx * frame.width as f64).round() as u32,
                    y: (cy * frame.height as f64).round() as u32,
                    width: ((cw * frame.width as f64).round() as u32).max(2),
                    height: ((ch * frame.height as f64).round() as u32).max(2),
                }
            };
            let show_grid =
                mode == "grid" || input.get("grid").and_then(Value::as_bool).unwrap_or(false);
            let grid = show_grid.then_some(ZoomGridSpec {
                columns: input.get("columns").and_then(Value::as_u64).unwrap_or(6) as usize,
                rows: input.get("rows").and_then(Value::as_u64).unwrap_or(6) as usize,
            });
            let img = compose_zoom(frame, crop, edge, grid)?;
            let path = cache_picture(data_dir, project_id, mode, rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": mode,
                    "at": at,
                    "crop": crop,
                    "grid": show_grid,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!(
                    "{mode} at {:.2}s ({}x{}) saved to {}",
                    at,
                    img.width,
                    img.height,
                    path.display()
                ),
            ))
        }
        "strip" | "filmstrip" => {
            let default_n = if mode == "filmstrip" { 8 } else { STRIP_TILES };
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(default_n)
                .clamp(2, 16);
            let from = input
                .get("from")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, dur);
            let to = input
                .get("to")
                .and_then(Value::as_f64)
                .unwrap_or(dur)
                .clamp(from, dur);
            let times = even_times(from, to, count);
            let (frames, w, h) = render_times(media, doc, scene, &times, TILE_LONG_EDGE, false)?;
            let tiles: Vec<LookTile> = frames
                .into_iter()
                .zip(times.iter())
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
                    "from": from,
                    "to": to,
                    "times": times,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!(
                    "{mode} ({} tiles, {:.2}s..{:.2}s) saved to {}",
                    times.len(),
                    from,
                    to,
                    path.display()
                ),
            ))
        }
        "compare" => {
            let t_a = input
                .get("from")
                .or_else(|| input.get("a"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, dur);
            let t_b = input
                .get("to")
                .or_else(|| input.get("b"))
                .and_then(Value::as_f64)
                .unwrap_or((dur * 0.5).max(t_a))
                .clamp(0.0, dur);
            let (frames, w, h) = render_times(media, doc, scene, &[t_a, t_b], VERSUS_EDGE, false)?;
            let left = frames[0].clone();
            let right = if is_diff {
                build_diff_heatmap(&frames[0], &frames[1])?
            } else {
                frames[1].clone()
            };
            let pair = ComparisonPair {
                left,
                right,
                left_label: format!("{t_a:.2}s"),
                right_label: if is_diff {
                    format!("diff {t_b:.2}s")
                } else {
                    format!("{t_b:.2}s")
                },
            };
            let res = kino_render_gpu::look::compose_side_by_side(&[pair], w, h)?;
            let changed = changed_pixels(&frames[0], &frames[1]);
            let total_px = (w as usize * h as usize).max(1);
            let pct = (changed as f64 / total_px as f64) * 100.0;
            let label = if is_diff { "diff" } else { "compare" };
            let path = cache_picture(data_dir, project_id, label, rev, &res.image)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": label,
                    "a": t_a,
                    "b": t_b,
                    "changedPixels": changed,
                    "changedPercent": (pct * 100.0).round() / 100.0,
                    "path": path,
                }),
                format!(
                    "{label} ({t_a:.2}s vs {t_b:.2}s, {pct:.1}% pixels changed) saved to {}",
                    path.display()
                ),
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
                let notes = state
                    .map(|st| reactions_at_time(st, &scene.id, t, 1.0))
                    .unwrap_or_default();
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

fn build_diff_heatmap(
    a: &RgbaFrameBuffer,
    b: &RgbaFrameBuffer,
) -> Result<RgbaFrameBuffer, RenderError> {
    if a.width != b.width || a.height != b.height {
        return Ok(b.clone());
    }
    let mut out = vec![0u8; a.data.len()];
    for ((pa, pb), dst) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0.iter())
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let diff = pa[0]
            .abs_diff(pb[0])
            .max(pa[1].abs_diff(pb[1]))
            .max(pa[2].abs_diff(pb[2]));
        let boost = diff.saturating_mul(2);
        *dst = [boost, diff / 2, 255u8.saturating_sub(boost), 255];
    }
    RgbaFrameBuffer::new(a.width, a.height, out)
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
