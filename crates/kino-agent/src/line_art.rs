//! `trace_image {layer, lines:true}` (`backend/line-art.mjs`): a clip's subject as drawn lines
//! (`kino_blocks::line_trace` traces). The clip's frames are read small (LINE_SIDE on the long
//! side), on twos (or at frameRate drawings a second), with the cut-out's alpha as the matte when
//! the clip has a cut-out, so only the subject is traced. The drawings go in a side file in the
//! media folder, named from the file's size and modified time and the settings (the same trace
//! answers at once from it), and the project gets one path layer that holds only
//! `{src, of, detail, frameRate}`: the renderer draws the drawing its clip shows
//! (`StageMedia::line_art`, `RasterCache`).
//!
//! Side files: `<uuid-shaped hash>.lines` beside the media, at most LINE_ART_BYTES together; the
//! oldest written go first. Tracing runs only when the op is called.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Instant, UNIX_EPOCH};

use kino_blocks::line_trace::{LINE_ART_VERSION, LineOptions, trace_lines};
use kino_schema::{Document, Layer, LayerType};
use serde_json::{Value, json};

use crate::reach_ops::Reached;

/// The traced frame's long side, px (keeps a face's eyes and mouth as separate strokes).
pub const LINE_SIDE: f64 = 480.0;
/// All .lines side files together (a guess: 10 s of a busy clip on twos is about 2 MB).
pub const LINE_ART_BYTES: u64 = 256 * 1024 * 1024;
/// Drawings in one trace at most: 60 s on twos (a guess at the longest rotoscoped shot).
const MAX_DRAWINGS: usize = 720;
/// Parsed side files kept in memory, keyed by path, size and modified time: at most this many,
/// and at most KEPT_BYTES of file text together, the oldest use out first.
const KEPT_FILES: usize = 8;
const KEPT_BYTES: u64 = 64 * 1024 * 1024;
/// The animated values a line layer takes over from its clip (cut_out's outline does the same).
pub(crate) const MOVE_KEYS: [&str; 10] = [
    "x", "y", "scaleX", "scaleY", "rotation", "skewX", "skewY", "opacity", "anchorX", "anchorY",
];
pub(crate) const PLACE_KEYS: [&str; 17] = [
    "parentId",
    "x",
    "y",
    "width",
    "height",
    "rotation",
    "scaleX",
    "scaleY",
    "skewX",
    "skewY",
    "anchor",
    "anchorX",
    "anchorY",
    "rotateX",
    "rotateY",
    "perspective",
    "playbackWindows",
];
/// Videos past this size are refused: no 4K decoding.
const MAX_VIDEO_SIDE: u32 = 1920;
const MAX_VIDEO_SHORT_SIDE: u32 = 1080;

/// One trace at a time: FFmpeg never runs twice at once for line art.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A side file's drawings: one path per drawing at source seconds `times`, in the traced frame's
/// pixels (`width` x `height`).
#[derive(Debug)]
pub struct LineArtFile {
    pub width: f64,
    pub height: f64,
    pub rate: f64,
    pub times: Vec<f64>,
    pub paths: Vec<Arc<str>>,
    pub strokes: u64,
    pub points: u64,
    pub ms_per_drawing: f64,
}

type Stamp = (u64, u128);

struct Kept {
    file: PathBuf,
    stamp: Stamp,
    data: Arc<LineArtFile>,
}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    Some((meta.len(), modified))
}

fn line_file(media_root: &Path, src: &str) -> Option<PathBuf> {
    let id = kino_store::parse_media_source(src)?.id;
    id.ends_with(".lines").then(|| media_root.join(id))
}

/// A side file's text parsed, or the reason it is not one (`loadedLineArt`).
fn parse_line_art(src: &str, text: &str) -> Result<LineArtFile, String> {
    let not_one = || {
        format!(
            "The line art {src} is not a kino line art file; trace the clip again (trace_image lines:true)."
        )
    };
    let data: Value = serde_json::from_str(text).map_err(|_| {
        format!(
            "The line art {src} could not be read; trace the clip again (trace_image lines:true)."
        )
    })?;
    let times: Option<Vec<f64>> = data["times"]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_f64).collect());
    let paths: Option<Vec<Arc<str>>> = data["paths"].as_array().map(|items| {
        items
            .iter()
            .map(|p| Arc::from(p.as_str().unwrap_or("")))
            .collect()
    });
    match (data["version"].as_u64(), times, paths) {
        (Some(LINE_ART_VERSION), Some(times), Some(paths))
            if times.len() == paths.len()
                && data["times"]
                    .as_array()
                    .is_some_and(|t| t.len() == times.len()) =>
        {
            Ok(LineArtFile {
                width: data["width"].as_f64().unwrap_or(0.0),
                height: data["height"].as_f64().unwrap_or(0.0),
                rate: data["rate"].as_f64().unwrap_or(0.0),
                times,
                paths,
                strokes: data["strokes"].as_u64().unwrap_or(0),
                points: data["points"].as_u64().unwrap_or(0),
                ms_per_drawing: data["msPerDrawing"].as_f64().unwrap_or(0.0),
            })
        }
        _ => Err(not_one()),
    }
}

fn remember(file: PathBuf, stamp: Stamp, data: Arc<LineArtFile>) {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|k| k.file != file);
    kept.push(Kept { file, stamp, data });
    while kept.len() > KEPT_FILES || kept.iter().map(|k| k.stamp.0).sum::<u64>() > KEPT_BYTES {
        if kept.len() <= 1 {
            break;
        }
        kept.remove(0);
    }
}

/// A side file's drawings, parsed once per size and modified time (`readLineArt`).
pub fn read_line_art(media_root: &Path, src: &str) -> Result<Arc<LineArtFile>, String> {
    let file = line_file(media_root, src).ok_or_else(|| {
        format!("The line art {src} is not a line art file in kino's media folder.")
    })?;
    let stamp = stamp_of(&file).ok_or_else(|| {
        format!("The line art {src} is missing; trace the clip again (trace_image lines:true).")
    })?;
    {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = kept.iter().position(|k| k.file == file && k.stamp == stamp) {
            let hit = kept.remove(at);
            let data = hit.data.clone();
            kept.push(hit);
            return Ok(data);
        }
    }
    let text = std::fs::read_to_string(&file).map_err(|_| {
        format!(
            "The line art {src} could not be read; trace the clip again (trace_image lines:true)."
        )
    })?;
    let data = Arc::new(parse_line_art(src, &text)?);
    remember(file, stamp, data.clone());
    Ok(data)
}

/// Keeps the side files within LINE_ART_BYTES, oldest first; `keep` is never deleted.
fn trim_side_files(media_root: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(media_root) else {
        return;
    };
    let mut files: Vec<(u128, String, u64)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".lines") {
                return None;
            }
            let (size, time) = stamp_of(&e.path())?;
            Some((time, name, size))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    files.sort();
    for (_, name, size) in files {
        if total <= LINE_ART_BYTES {
            break;
        }
        if name == keep {
            continue;
        }
        let _ = std::fs::remove_file(media_root.join(&name));
        total = total.saturating_sub(size);
    }
}

/// Luma (and the alpha as a matte, when the picture has any) of RGBA pixels, over black so the
/// matte's edge is an edge too (the subject's silhouette).
fn luma_of(rgba: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    let count = rgba.len() / 4;
    let mut gray = vec![0u8; count];
    let mut alpha = vec![0u8; count];
    let mut matte = false;
    for p in 0..count {
        let i = p * 4;
        let a = rgba[i + 3];
        alpha[p] = a;
        if a < 250 {
            matte = true;
        }
        let luma = 0.2126 * f64::from(rgba[i])
            + 0.7152 * f64::from(rgba[i + 1])
            + 0.0722 * f64::from(rgba[i + 2]);
        gray[p] = ((luma * f64::from(a)) / 255.0 + 0.5).floor() as u8;
    }
    (gray, matte.then_some(alpha))
}

fn grid_of(width: u32, height: u32) -> (usize, usize) {
    let factor = (LINE_SIDE / f64::from(width.max(height))).min(1.0);
    // Even sizes: FFmpeg's scale keeps them exact.
    let even = |v: u32| (2.0 * (f64::from(v) * factor / 2.0).round()).max(2.0) as usize;
    (even(width), even(height))
}

/// The source seconds a clip plays over the scene: [first, last].
fn played_range(layer: &Layer, duration: f64) -> [f64; 2] {
    if layer.layer_type != LayerType::Video {
        return [0.0, 0.0];
    }
    let times: Vec<f64> = (0..=96)
        .map(|k| kino_anim::playback::media_frame_state(layer, f64::from(k) / 96.0 * duration))
        .filter(|state| state.visible && state.source_time.is_finite())
        .map(|state| state.source_time)
        .collect();
    if times.is_empty() {
        return [0.0, 0.0];
    }
    [
        times.iter().copied().fold(f64::INFINITY, f64::min),
        times.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ]
}

struct Traced {
    width: usize,
    height: usize,
    rate: f64,
    times: Vec<f64>,
    paths: Vec<String>,
    strokes: usize,
    points: usize,
    ms: f64,
}

struct Clip {
    file: PathBuf,
    video: bool,
    size: (u32, u32),
    fps: f64,
    alpha: bool,
    range: [f64; 2],
    rate: f64,
    detail: f64,
}

/// The drawings of a clip (`traceClip`): a still once, a video's every `step`-th frame.
fn trace_clip(clip: &Clip) -> Result<Traced, String> {
    let mut traced = Traced {
        width: 0,
        height: 0,
        rate: 0.0,
        times: Vec::new(),
        paths: Vec::new(),
        strokes: 0,
        points: 0,
        ms: 0.0,
    };
    let trace = |rgba: &[u8], grid: (usize, usize), traced: &mut Traced| {
        let started = Instant::now();
        let (gray, mask) = luma_of(rgba);
        let options = LineOptions {
            mask: mask.as_deref(),
            detail: clip.detail,
            ..LineOptions::default()
        };
        let lines = trace_lines(&gray, grid.0, grid.1, &options);
        traced.ms += started.elapsed().as_secs_f64() * 1000.0;
        traced.strokes = traced.strokes.max(lines.strokes);
        traced.points = traced.points.max(lines.points);
        lines.d
    };
    if !clip.video {
        let picture = image::open(&clip.file)
            .map_err(|e| format!("could not decode the picture for line art: {e}"))?
            .to_rgba8();
        let grid = grid_of(picture.width(), picture.height());
        let sized = image::imageops::resize(
            &picture,
            grid.0 as u32,
            grid.1 as u32,
            image::imageops::FilterType::Triangle,
        );
        (traced.width, traced.height) = grid;
        traced.times.push(0.0);
        let d = trace(sized.as_raw(), grid, &mut traced);
        traced.paths.push(d);
        return Ok(traced);
    }
    let grid = grid_of(clip.size.0, clip.size.1);
    (traced.width, traced.height) = grid;
    let step = (clip.fps / clip.rate).round().max(1.0) as u64;
    // From a frame on the drawing grid, so the same frames are drawn whatever part is traced.
    let first = ((clip.range[0] * clip.fps) / step as f64).floor() as u64 * step;
    let from = first as f64 / clip.fps;
    let span = (1.0 / clip.fps).max(clip.range[1] - from + 1.0 / clip.fps);
    let mut command = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    command.args(["-hide_banner", "-nostdin", "-v", "error"]);
    if clip.alpha {
        command.args(["-c:v", "libvpx-vp9"]);
    }
    command
        .arg("-ss")
        .arg(format!("{from}"))
        .arg("-t")
        .arg(format!("{span}"))
        .arg("-i")
        .arg(&clip.file)
        .arg("-vf")
        .arg(format!(
            "select='not(mod(n\\,{step}))',scale={}:{}:flags=area,format=rgba",
            grid.0, grid.1
        ))
        .args(["-fps_mode", "passthrough", "-frames:v"])
        .arg(MAX_DRAWINGS.to_string())
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("FFmpeg did not start for line art: {e}"))?;
    let mut stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture.")?;
    let mut frame = vec![0u8; grid.0 * grid.1 * 4];
    let mut index = 0u64;
    loop {
        match stdout.read_exact(&mut frame) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("FFmpeg could not read the clip for line art: {e}")),
        }
        let seconds = (first + index * step) as f64 / clip.fps;
        traced.times.push((seconds * 10000.0).round() / 10000.0);
        let d = trace(&frame, grid, &mut traced);
        traced.paths.push(d);
        index += 1;
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let said: String = errors.trim().chars().take(200).collect();
        return Err(format!(
            "FFmpeg could not read the clip for line art: {said}"
        ));
    }
    if traced.times.is_empty() {
        return Err("no frames could be read from the clip for line art.".into());
    }
    traced.rate = clip.fps / step as f64;
    Ok(traced)
}

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// Whether an animation of the clip is a move the lines take over (`MOVE_KEYS` only).
pub(crate) fn moves_only(animation: &Value) -> bool {
    let kind = animation["kind"].as_str().unwrap_or("");
    if !["custom", "in", "out", "hide", "show"].contains(&kind) {
        return false;
    }
    let mut values = vec![&animation["from"], &animation["to"]];
    if let Some(keys) = animation["keys"].as_array() {
        values.extend(keys.iter().map(|key| &key["value"]));
    }
    values.into_iter().all(|v| {
        v.as_object().is_none_or(|map| {
            map.iter()
                .all(|(key, value)| value.is_null() || MOVE_KEYS.contains(&key.as_str()))
        })
    })
}

/// Runs one prepared trace_image {lines:true} op on `doc` (`applyLineArt`).
pub async fn apply(media_root: &Path, doc: &Document, op: &Value) -> Result<Reached, String> {
    let layer_id = op.get("layerId").and_then(Value::as_str).ok_or(
        "trace_image lines:true needs layer: the video or image layer to draw (media works only without lines).",
    )?;
    if let Some(detail) = op.get("detail")
        && !detail.as_f64().is_some_and(|d| (0.0..=1.0).contains(&d))
    {
        return Err("detail is from 0 (outline and main lines) to 1 (every edge).".into());
    }
    if let Some(rate) = op.get("frameRate")
        && !rate.as_f64().is_some_and(|r| (1.0..=30.0).contains(&r))
    {
        return Err("frameRate is drawings a second, 1 to 30 (12 is on twos at 24 fps).".into());
    }
    for key in [
        "region",
        "colors",
        "smooth",
        "minArea",
        "background",
        "as",
        "time",
    ] {
        if op.get(key).is_some_and(|v| !v.is_null()) {
            return Err(format!(
                "{key} is for trace_image without lines; lines:true traces the whole clip."
            ));
        }
    }
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or("trace_image needs a scene.")?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
        return Err(format!(
            "trace_image lines:true reads a video or image layer, and \"{}\" is a {} layer.",
            layer.name,
            layer.layer_type.as_str()
        ));
    }
    // The cut-out (the subject with its matte as alpha): the layer itself, or the copy cut_out
    // made of it.
    let cutout = if layer.extra.contains_key("cutoutOf") {
        Some(layer)
    } else {
        scene.layers.iter().find(|l| {
            l.extra.get("cutoutOf").and_then(Value::as_str) == Some(layer.id.as_str())
                && l.layer_type == layer.layer_type
                && l.extra.get("cutoutOutput").and_then(Value::as_str) != Some("matte")
        })
    };
    let src = &cutout.unwrap_or(layer).src;
    let id = kino_store::parse_media_source(src).map(|p| p.id);
    let file = id.as_ref().map(|id| media_root.join(id));
    let (Some(id), Some(file)) = (id, file.filter(|f| f.is_file())) else {
        return Err(format!(
            "the clip {src:?} is not in kino's media library; import it with project {{action:\"import\", file}} and use its src."
        ));
    };
    let video = layer.layer_type == LayerType::Video;
    let detail = op.get("detail").and_then(Value::as_f64).unwrap_or(0.5);
    let (size, fps) = if video {
        let probe_file = file.clone();
        let (w, h, fps) =
            tokio::task::spawn_blocking(move || crate::track_op::probe_video(&probe_file))
                .await
                .map_err(|e| e.to_string())??;
        if w.max(h) > MAX_VIDEO_SIDE || w.min(h) > MAX_VIDEO_SHORT_SIDE {
            return Err(format!(
                "The clip is {w}x{h}; trace_image lines reads videos up to 1080p (no 4K decoding). Import a 1080p copy and trace that."
            ));
        }
        ((w, h), fps)
    } else {
        ((0, 0), 0.0)
    };
    // On twos: half the clip's frames up to 30 fps, about 12 drawings a second above it.
    let rate = op
        .get("frameRate")
        .and_then(Value::as_f64)
        .or(layer.frame_rate)
        .unwrap_or(if fps <= 30.0 {
            fps / 2.0
        } else {
            fps / (fps / 12.0).round()
        });
    let range = played_range(layer, scene.duration);
    let (bytes, modified) = stamp_of(&file).unwrap_or((0, 0));
    let settings = json!({
        "v": LINE_ART_VERSION, "side": LINE_SIDE, "id": id, "size": bytes,
        "mtime": modified as u64, "detail": detail, "rate": round_to(rate, 3),
        "range": [round_to(range[0], 3), round_to(range[1], 3)],
    });
    let hash = crate::track_op::cache_key(&settings);
    let name = format!(
        "{}-{}-{}-{}-{}.lines",
        &hash[0..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..32]
    );
    let target = media_root.join(&name);
    let lines_src = format!("/api/media/{name}");
    let known = target
        .is_file()
        .then(|| read_line_art(media_root, &lines_src).ok())
        .flatten();
    let cached = known.is_some();
    let data = match known {
        Some(data) => data,
        None => {
            let _turn = ONE_AT_A_TIME.lock().await;
            let clip = Clip {
                alpha: cutout.is_some() && file.extension().is_some_and(|e| e == "webm"),
                file: file.clone(),
                video,
                size,
                fps,
                range,
                rate,
                detail,
            };
            let traced = tokio::task::spawn_blocking(move || trace_clip(&clip))
                .await
                .map_err(|e| format!("trace_image stopped: {e}"))??;
            let ms_per_drawing = round_to(traced.ms / traced.times.len() as f64, 1);
            let saved = json!({
                "version": LINE_ART_VERSION, "width": traced.width, "height": traced.height,
                "rate": traced.rate, "times": traced.times, "paths": traced.paths,
                "strokes": traced.strokes, "points": traced.points, "msPerDrawing": ms_per_drawing,
            });
            let temporary = media_root.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
            std::fs::write(&temporary, saved.to_string())
                .map_err(|e| format!("the line art could not be saved: {e}"))?;
            std::fs::rename(&temporary, &target)
                .map_err(|e| format!("the line art could not be saved: {e}"))?;
            trim_side_files(media_root, &name);
            let data = Arc::new(LineArtFile {
                width: traced.width as f64,
                height: traced.height as f64,
                rate: traced.rate,
                times: traced.times,
                paths: traced.paths.into_iter().map(Arc::from).collect(),
                strokes: traced.strokes as u64,
                points: traced.points as u64,
                ms_per_drawing,
            });
            if let Some(stamp) = stamp_of(&target) {
                remember(target.clone(), stamp, data.clone());
            }
            data
        }
    };
    if !data.paths.iter().any(|p| !p.is_empty()) {
        return Err(format!(
            "no lines were found in \"{}\": every drawing is empty. Send a higher detail, or trace a clip with a clearer subject.",
            layer.name
        ));
    }

    let layer_name = op
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("lines")
        .to_string();
    let source = serde_json::to_value(layer).map_err(|e| e.to_string())?;
    let mut value = serde_json::to_value(kino_schema::create_layer(LayerType::Path))
        .map_err(|e| e.to_string())?;
    for key in PLACE_KEYS {
        if let Some(v) = source.get(key).filter(|v| !v.is_null()) {
            value[key] = v.clone();
        }
    }
    if let Some(group_id) = op.get("groupId").and_then(Value::as_str) {
        value["id"] = json!(group_id);
    }
    let frame_rate = round_to(data.rate, 3);
    value["name"] = json!(layer_name);
    value["cutoutOf"] = json!(layer.id);
    value["allowOverlap"] = json!(true);
    value["lineArt"] =
        json!({ "src": lines_src, "of": layer.id, "detail": detail, "frameRate": frame_rate });
    value["path"] = json!("M0 0");
    value["pathBounds"] = json!({ "x": 0, "y": 0, "width": data.width, "height": data.height });
    value["fillEnabled"] = json!(false);
    value["stroke"] = json!("#ffffff");
    value["strokeWidth"] = json!(3);
    if let Some(shows) = kino_ops::helpers::clip_show_window(layer, scene.duration) {
        let mut windows = value["playbackWindows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        windows.push(serde_json::to_value(shows).map_err(|e| e.to_string())?);
        value["playbackWindows"] = Value::Array(windows);
    }
    // The clip's moves (a push, a slide, a turn, its fades) go on the lines too, so they stay
    // on the subject.
    let moves: Vec<Value> = source["animations"]
        .as_array()
        .map(|all| {
            all.iter()
                .filter(|a| moves_only(a))
                .map(|a| {
                    let mut copy = a.clone();
                    copy["id"] = json!(uuid::Uuid::new_v4().to_string());
                    copy
                })
                .collect()
        })
        .unwrap_or_default();
    value["animations"] = Value::Array(moves);
    let lines: Layer = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let mut next = doc.clone();
    next.scenes
        .iter_mut()
        .find(|s| s.id == scene_id)
        .ok_or("trace_image needs a scene.")?
        .layers
        .push(lines);

    let mut notes = Vec::new();
    if cutout.is_none() {
        notes.push(format!(
            "trace_image lines: \"{0}\" has no cut-out, so the whole frame was traced; run cut_out {{layer:\"{0}\"}} first to draw only the subject.",
            layer.name
        ));
    }
    let drawings = data.times.len();
    notes.push(format!(
        "trace_image lines: \"{layer_name}\" draws {drawings} drawing{} ({} a second, matte {}), up to {} strokes and {} points, {} ms a drawing{}; file {lines_src}.",
        if drawings == 1 { "" } else { "s" },
        round_to(data.rate, 2),
        if cutout.is_some() { "cut-out" } else { "none" },
        data.strokes,
        data.points,
        data.ms_per_drawing,
        if cached { ", cached" } else { "" },
    ));
    Ok(Reached {
        document: next,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage_media::StageMedia;
    use kino_render_gpu::RenderFrameOptions;
    use kino_store::MediaLibrary;

    async fn import(library: &MediaLibrary, file: &Path) -> String {
        let made = crate::media_import::import_media_file(library, file, None, None)
            .await
            .expect("import");
        made.record.src.expect("src")
    }

    fn trace_op(scene: &str, layer: &str) -> Value {
        json!({ "op": "trace_image", "sceneId": scene, "layerId": layer, "lines": true,
                "groupId": format!("lines-{layer}"), "name": "lines" })
    }

    /// A clip of a box sliding right is traced on twos into a side file, and the rendered lines
    /// layer draws the box's edges where the clip shows it at that time, nowhere else.
    #[tokio::test]
    async fn a_traced_clip_draws_its_edges_at_each_time() {
        let root = std::env::temp_dir().join(format!("kino-lines-{}", uuid::Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let clip = root.join("slide.mp4");
        let made = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=c=black:s=160x90:r=10:d=1[bg];color=c=white:s=40x50:r=10:d=1[box];[bg][box]overlay=x='20+t*50':y=20")
            .args(["-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping line art: no ffmpeg here");
            return;
        }
        let mut document = kino_schema::create_document();
        let scene = &mut document.scenes[0];
        (scene.width, scene.height, scene.duration) = (160.0, 90.0, 1.0);
        scene.background_enabled = false;
        let mut video = kino_schema::create_layer(LayerType::Video);
        (video.x, video.y, video.width, video.height) = (0.0, 0.0, 160.0, 90.0);
        (video.id, video.name, video.media_duration) = ("clip".into(), "Clip".into(), 1.0);
        video.src = import(&library, &clip).await;
        // A picture's cut-out (transparent around the subject) traces only the subject.
        let mut cut = image::RgbaImage::new(160, 90);
        for (x, y, pixel) in cut.enumerate_pixels_mut() {
            if (40..100).contains(&x) && (20..70).contains(&y) {
                *pixel = image::Rgba([128, 128, 128, 255]);
            }
        }
        let picture = root.join("subject.png");
        cut.save(&picture).unwrap();
        let mut subject = kino_schema::create_layer(LayerType::Image);
        (subject.id, subject.name) = ("cut".into(), "Cut".into());
        subject.src = import(&library, &picture).await;
        subject.extra.insert("cutoutOf".into(), json!("photo"));
        scene.layers = vec![video, subject];
        let scene_id = scene.id.clone();
        let media_root = library.media_path("");

        let reached = apply(&media_root, &document, &trace_op(&scene_id, "clip"))
            .await
            .unwrap();
        let said = reached.notes.join(" ");
        assert!(
            said.contains("draws 5 drawings (5 a second, matte none)")
                && said.contains("has no cut-out, so the whole frame was traced"),
            "{said}"
        );
        let lines = reached.document.scenes[0].layers.last().unwrap();
        let art = lines.extra.get("lineArt").expect("lineArt");
        let src = art["src"].as_str().unwrap();
        assert!(src.ends_with(".lines") && art["of"] == "clip" && art["frameRate"] == 5.0);
        assert_eq!(lines.extra.get("cutoutOf"), Some(&json!("clip")));
        let file = read_line_art(&media_root, src).unwrap();
        assert_eq!(file.times, vec![0.0, 0.2, 0.4, 0.6, 0.8]);
        let again = apply(&media_root, &document, &trace_op(&scene_id, "clip"))
            .await
            .unwrap();
        assert!(
            again.notes.join(" ").contains(", cached;"),
            "{:?}",
            again.notes
        );
        let cut_out = apply(&media_root, &document, &trace_op(&scene_id, "cut"))
            .await
            .unwrap();
        let said = cut_out.notes.join(" ");
        assert!(
            said.contains("draws 1 drawing (0 a second, matte cut-out)")
                && !said.contains("no cut-out"),
            "{said}"
        );

        // At 0.6 s the box spans x 50-90: lines there, none where it started (x 20) or inside.
        let media = StageMedia::new(&library);
        let document = reached.document;
        let mut compositor = media.compositor(&document).unwrap();
        let options = RenderFrameOptions {
            hide: vec!["clip".into(), "cut".into()],
            ..RenderFrameOptions::default()
        };
        let frame = compositor
            .render_frame_rgba(&document, &scene_id, 0.6, &options, Some(&media))
            .unwrap();
        let bright = |xs: std::ops::RangeInclusive<usize>, y: usize| {
            xs.map(|x| frame[(y * 160 + x) * 4]).max().unwrap_or(0)
        };
        assert!(bright(47..=53, 45) > 200, "no line at the box's left edge");
        assert!(bright(87..=93, 45) > 200, "no line at the box's right edge");
        assert!(bright(16..=24, 45) < 40, "a line where the box was at 0 s");
        assert!(bright(62..=78, 45) < 40, "a line inside the box");
        assert!(media.problems().is_empty(), "{:?}", media.problems());
        std::fs::remove_dir_all(root).unwrap();
    }
}
