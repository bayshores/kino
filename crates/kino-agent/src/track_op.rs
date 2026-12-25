//! `track` and `pin` object-tracking operations.
//!
//! track follows an object through a video layer's file with Apple Vision's VNTrackObjectRequest
//! in the bundled kino-cutout helper: point or box is where it is at file second `at`, in % of the
//! source frame. FFmpeg decodes small BGRA frames (at most 960 px on the long side, at most 30 a
//! second, never 4K) straight into the helper, forward from `at` to the end of the part of the file
//! the layer plays and then backward to its start. The file boxes are placed on the scene through
//! the layer's place, size and media offset, one sample a frame of the scene, and kept as
//! `scene.tracks`. A track made again under the same name replaces it and moves its pins.
//!
//! pin makes any layer follow a track: `layer.pin` holds the track's path with low-confidence
//! frames held at the last good place, and the renderer moves the layer there.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use kino_anim::playback::{media_frame_state, media_playback_range};
use kino_anim::{EvalContext, evaluate_layer};
use kino_geom::matrix::Affine2D;
use kino_geom::{Surface, surface_point, surface_scale};
use kino_ops::{media_id_from_source, world_matrix_of};
use kino_platform::helpers::{CutoutEnginesInfo, HelperDiscovery, HelperKind, TrackedBox};
use kino_schema::{Document, Layer, LayerPin, Scene, SceneTrack};
use serde_json::{Value, json};

use crate::AgentService;
use crate::camera_track::{self, Filmed, Place};
use crate::file_cache::{cache_key, file_stamp, prune};
pub(crate) use crate::numbers::round;
use crate::reach_ops::Reached;
use crate::surface_track::{self, Followed, Pick};

/// Frames under this confidence hold the last good place.
pub const LOW_CONFIDENCE: f64 = 0.5;
pub const MAX_PIN_SAMPLES: usize = 3600;
pub const MAX_TRACKS: usize = 32;
/// A point tracks the 8% square around it.
const POINT_BOX: f64 = 8.0;
/// Vision's tracker works on small pictures; this keeps a 1080p clip quick and never decodes 4K.
const TRACK_SIDE: f64 = 960.0;
const MAX_FPS: f64 = 30.0;
/// The longest stretch one track follows, so one edit never runs for minutes.
const MAX_TRACK_SECONDS: f64 = 60.0;
const TRACK_FORMAT: u32 = 1;
/// Finished tracks kept on disk (one small JSON file each); the oldest go first.
const MAX_CACHED_TRACKS: usize = 200;

pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "track" => {
            "track {layer, at, point | box | surface | corners | camera:true, name?}: follows an object through a video layer on this computer (Apple Vision, no download): point [x, y] or box [x, y, w, h] in % of the source frame where it is at file second at (look {mode:\"source\"} shows the frame); runs forward and back through the part of the file the layer plays and keeps the path on the scene as a track named name (default \"<layer> track\"); the receipt gives frames, confidence and where it fell under 0.5. Files up to 2048 px, 60 s a track. surface [x, y] is one spot on flat ground, a wall or a road (depth gives its lean), corners [[x, y] x4] the corners of a sign, screen, door or page, top left first and clockwise: these follow the flat surface itself in perspective, 30 s a track, and what is pinned to them lies on it. camera:true needs nothing else: it finds how the real camera moved, so that layers and 3D models can stand anywhere in the filmed place, 30 s a track; the camera must travel, not only turn."
        }
        "pin" => {
            "pin {layer, to, offset?, scale?, fill?, spot?, at?, lies?}: the layer follows the track named to: its center on the track's center plus offset [dx, dy] (scene pixels), growing with the object when scale is true; frames under 0.5 confidence hold the last good place (check track_lost names them); to null lets go. On a surface track the layer is painted on the surface: its size, offset, rotation and moves are measured along it, and fill:true stretches it to the track's corners. On a camera track, spot [x, y] (% of the source frame, at scene second at) is where the layer stands, foot on the spot, as big as it is there and then; lies:true lays it on the ground or wall there; a script layer stays where it is and draws with frame.camera, whose 0 is the spot."
        }
        "stabilize" => crate::stabilize_op::help(),
        "cut_out" => crate::cutout_op::help(),
        "depth" => crate::depth_op::help(),
        "lip_sync" => crate::lip_sync_op::HELP,
        "pose" => crate::pose_op::HELP,
        _ => return None,
    })
}

pub(crate) fn label(layer: &Layer) -> &str {
    if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    }
}

/// The samples with each frame under LOW_CONFIDENCE moved to the last good one (the first good
/// one before any).
pub fn hold_low_frames(samples: &[[f64; 6]]) -> Vec<[f64; 6]> {
    let Some(first) = samples
        .iter()
        .find(|s| s[5] >= LOW_CONFIDENCE)
        .or(samples.first())
    else {
        return Vec::new();
    };
    let mut last = *first;
    samples
        .iter()
        .map(|s| {
            if s[5] >= LOW_CONFIDENCE {
                last = *s;
                *s
            } else {
                [s[0], last[1], last[2], last[3], last[4], s[5]]
            }
        })
        .collect()
}

/// A surface's rows with each unsure one replaced by the last sure one (the first one before any).
fn hold_low_rows(samples: &[[f64; 6]], rows: &[Surface]) -> Vec<Surface> {
    let sure = |i: usize| samples.get(i).is_some_and(|s| s[5] >= LOW_CONFIDENCE);
    let first = (0..rows.len()).find(|i| sure(*i)).unwrap_or(0);
    let mut last = first;
    (0..rows.len())
        .map(|i| {
            last = if sure(i) { i } else { last };
            rows[last]
        })
        .collect()
}

/// Runs of a path under LOW_CONFIDENCE lasting over `seconds`, as "from-to s".
pub fn low_runs(path: &[[f64; 6]], seconds: f64) -> Vec<String> {
    let mut runs = Vec::new();
    let (mut start, mut previous) = (None::<f64>, 0.0);
    for sample in path {
        if sample[5] < LOW_CONFIDENCE {
            start.get_or_insert(sample[0]);
            previous = sample[0];
            continue;
        }
        if let Some(from) = start.take()
            && previous - from > seconds
        {
            runs.push((from, previous));
        }
    }
    if let Some(from) = start
        && previous - from > seconds
    {
        runs.push((from, previous));
    }
    runs.into_iter()
        .map(|(a, b)| format!("{}-{} s", round(a, 2), round(b, 2)))
        .collect()
}

fn at_scene(track: &SceneTrack) -> f64 {
    track
        .extra
        .get("atScene")
        .and_then(Value::as_f64)
        .or_else(|| track.samples.first().map(|s| s[0]))
        .unwrap_or(0.0)
}

/// pin's copy of a track: its samples with low frames held, and the object's size at the
/// track's start.
fn pin_of(track: &SceneTrack, offset: [f64; 2], scale: bool, fill: Option<[f64; 2]>) -> LayerPin {
    let start = at_scene(track);
    let base = track
        .samples
        .iter()
        .copied()
        .reduce(|best, s| {
            if (s[0] - start).abs() < (best[0] - start).abs() {
                s
            } else {
                best
            }
        })
        .map(|s| [s[3], s[4]]);
    LayerPin {
        track: track.name.clone(),
        offset,
        scale,
        base,
        path: hold_low_frames(&track.samples),
        toward: None,
        surface: (track.surface.as_ref()).map(|rows| hold_low_rows(&track.samples, rows)),
        camera: None,
        fill,
        extra: Default::default(),
    }
}

pub(crate) fn scene_of<'a>(doc: &'a mut Document, op: &Value) -> Result<&'a mut Scene, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    doc.scenes
        .iter_mut()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| format!("No scene \"{scene_id}\"."))
}

pub(crate) fn layer_index(scene: &Scene, op: &Value, what: &str) -> Result<usize, String> {
    let id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what} needs layer: a layer's name or code."))?;
    scene
        .layers
        .iter()
        .position(|l| l.id == id)
        .ok_or_else(|| format!("No layer \"{id}\" in this scene."))
}

/// `pin {layer, to, offset?, scale?}` (`runPin`).
pub fn pin(doc: &Document, op: &Value) -> Result<Reached, String> {
    let mut next = doc.clone();
    let scene = scene_of(&mut next, op)?;
    let index = layer_index(scene, op, "pin")?;
    let to = match op.get("to") {
        Some(Value::Null) => {
            scene.layers[index].pin = None;
            let name = label(&scene.layers[index]).to_string();
            return Ok(Reached {
                document: next,
                notes: vec![format!("pin: \"{name}\" let go of its track (unpinned)")],
            });
        }
        Some(Value::String(name)) if !name.is_empty() => name.clone(),
        _ => {
            return Err(
                "pin needs to: the name of a track in this scene, or null to let go.".into(),
            );
        }
    };
    let offset = match op.get("offset") {
        None | Some(Value::Null) => [0.0, 0.0],
        Some(Value::Array(items))
            if items.len() == 2 && items.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)) =>
        {
            [
                items[0].as_f64().unwrap_or(0.0),
                items[1].as_f64().unwrap_or(0.0),
            ]
        }
        Some(_) => return Err("pin offset is [dx, dy] in scene pixels.".into()),
    };
    let tracks = scene.tracks.clone().unwrap_or_default();
    let Some(track) = tracks.iter().find(|t| t.name == to) else {
        let names: Vec<String> = tracks.iter().map(|t| format!("\"{}\"", t.name)).collect();
        let tail = if names.is_empty() {
            "; make one first with track {layer, at, point}".to_string()
        } else {
            format!("; its tracks are {}", names.join(", "))
        };
        return Err(format!("No track \"{to}\" in this scene{tail}."));
    };
    let layer = &scene.layers[index];
    if track.layer_id.as_deref() == Some(layer.id.as_str()) {
        return Err("A layer cannot be pinned to a track of itself.".into());
    }
    if layer.parent_id.is_some() {
        return Err(format!(
            "\"{}\" is inside a group; pin a layer at the top of the scene (or the group itself).",
            label(layer)
        ));
    }
    if track.camera.is_some() {
        let place = Place::asked(op, track)?;
        let layer = scene.layers[index].clone();
        let pin = camera_track::pin_in_room(scene, track, &layer, place, offset)?;
        scene.layers[index].pin = Some(pin);
        let note = camera_track::stands(&layer, &to, place);
        return Ok(Reached {
            document: next,
            notes: vec![note],
        });
    }
    let layer = &mut scene.layers[index];
    let fill = match (op.get("fill") == Some(&json!(true)), track.page) {
        (false, _) => None,
        (true, Some(page)) => Some(page),
        (true, None) => {
            return Err(format!(
                "pin fill needs a track made with corners [top left, top right, bottom right, bottom left]; \"{to}\" has none."
            ));
        }
    };
    layer.pin = Some(pin_of(
        track,
        offset,
        op.get("scale") == Some(&json!(true)),
        fill,
    ));
    let mut note = if track.surface.is_some() {
        format!(
            "pin: \"{}\" lies on \"{}\" in perspective; its own moves, size and rotation now happen on that surface",
            label(layer),
            track.name
        )
    } else {
        format!("pin: \"{}\" follows track \"{}\"", label(layer), track.name)
    };
    let low = low_runs(&track.samples, 0.3);
    if !low.is_empty() {
        note.push_str(&format!(
            "; the track is unsure at {}; the layer holds still there (check track_lost)",
            low.join(", ")
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

/// The file box at file second `time`: straight between the track's frames.
pub(crate) fn file_box_at(frames: &[[f64; 6]], time: f64) -> [f64; 6] {
    let first = frames[0];
    let last = frames[frames.len() - 1];
    if time <= first[0] {
        return first;
    }
    if time >= last[0] {
        return last;
    }
    let index = frames.iter().position(|f| f[0] > time).unwrap_or(1);
    let (a, b) = (frames[index - 1], frames[index]);
    let share = (time - a[0]) / (b[0] - a[0]);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share)
}

/// Where a box ([x, y, w, h] in % of the source frame) is drawn on the scene at time `t`:
/// [x0, y0, x1, y1] in scene pixels, or None when the layer has no size (`subjectOnScene`). The
/// picture sits inside the layer's box at its own shape ("contain") when the file's size is known.
pub(crate) fn subject_on_scene(
    scene: &Scene,
    layer: &Layer,
    t: f64,
    rect: [f64; 4],
    source: (f64, f64),
) -> Option<[f64; 4]> {
    let place = picture_on_scene(scene, layer, t, source)?;
    let [x, y, w, h] = rect;
    let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        .map(|(u, v)| place.transform_point(u / 100.0, v / 100.0));
    let xs = corners.map(|c| c.x);
    let ys = corners.map(|c| c.y);
    Some([
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ])
}

/// Where the layer's picture is drawn on the scene at time `t`: takes shares of the picture (0 to
/// 1 both ways) to scene pixels.
pub(crate) fn picture_on_scene(
    scene: &Scene,
    layer: &Layer,
    t: f64,
    source: (f64, f64),
) -> Option<Affine2D> {
    let ctx = EvalContext::layer_default();
    let eval = |l: &Layer| evaluate_layer(l, t, &ctx).unwrap_or_else(|_| l.clone());
    let at = eval(layer);
    if at.width <= 0.0 || at.height <= 0.0 {
        return None;
    }
    let mut chain = vec![at.clone()];
    let mut parent = layer.parent_id.clone();
    while let Some(id) = parent {
        let Some(group) = scene.layers.iter().find(|l| l.id == id) else {
            break;
        };
        if chain.iter().any(|l| l.id == group.id) {
            break;
        }
        chain.push(eval(group));
        parent = group.parent_id.clone();
    }
    let matrix = world_matrix_of(&at, &chain);
    let (sw, sh) = source;
    let (pw, ph, px, py) = if sw > 0.0 && sh > 0.0 {
        let s = (at.width / sw).min(at.height / sh);
        (
            sw * s,
            sh * s,
            (at.width - sw * s) / 2.0,
            (at.height - sh * s) / 2.0,
        )
    } else {
        (at.width, at.height, 0.0, 0.0)
    };
    Some(matrix.multiply(Affine2D([pw, 0.0, 0.0, ph, px, py])))
}

/// The kino-cutout helper and what it can do, or the plain reason it cannot run here.
pub(crate) fn cutout_helper(
    svc: &AgentService,
    what: &str,
    feature: &str,
) -> Result<(PathBuf, CutoutEnginesInfo), String> {
    let path = HelperDiscovery::for_current_process(svc.config().repo_root.clone())
        .resolve(HelperKind::Cutout)
        .ok_or_else(|| {
            format!(
                "{what} uses Apple Vision through the kino-cutout helper, which this kino does not have (kino.app carries it on macOS; KINO_CUTOUT_HELPER names a built one). Nothing was changed."
            )
        })?;
    let out = Command::new(&path)
        .arg("--engines")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{what}: the kino-cutout helper did not start ({e})."))?;
    let info: CutoutEnginesInfo = serde_json::from_slice(&out.stdout).map_err(|_| {
        format!("{what}: the kino-cutout helper did not say what it can do (an old build?).")
    })?;
    let able = match feature {
        "track" => info.track,
        "stabilize" => info.stabilize,
        "person" => info.person,
        "depth" => info.depth,
        "redraw" => info.run && info.subject,
        _ => info.subject,
    };
    if !able {
        return Err(format!(
            "{what}: this kino-cutout helper (version {}, macOS {}) cannot {feature}; a newer kino.app carries one that can.",
            info.version, info.mac_os
        ));
    }
    Ok((path, info))
}

/// The library file a media layer plays: its id and path, or the refusal.
pub(crate) fn library_file(svc: &AgentService, layer: &Layer) -> Result<(String, PathBuf), String> {
    let missing = || {
        format!(
            "\"{}\" is not in kino's media library; import the file with project {{action:\"import\", file}} and use its src.",
            label(layer)
        )
    };
    let id = media_id_from_source(&layer.src).ok_or_else(missing)?;
    let path = svc.media().media_path(&id);
    if !path.is_file() {
        return Err(missing());
    }
    Ok((id, path))
}

/// The video's size and frame rate from ffprobe.
pub(crate) fn probe_video(path: &Path) -> Result<(u32, u32, f64), String> {
    let config = kino_render_gpu::FfmpegPipeConfig::default();
    let probe = kino_render_gpu::ffmpeg_pipe::probe_media(&config, path)
        .map_err(|e| format!("The clip could not be read: {e}"))?;
    match (probe.width, probe.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Ok((w, h, probe.fps.unwrap_or(MAX_FPS))),
        _ => Err("The clip has no picture to read.".into()),
    }
}

pub(crate) fn track_size(width: u32, height: u32) -> (u32, u32) {
    let scale = (TRACK_SIDE / f64::from(width.max(height))).min(1.0);
    let even = |v: u32| (2.0 * (f64::from(v) * scale / 2.0).round()).max(2.0) as u32;
    (even(width), even(height))
}

pub(crate) fn decode_command(
    source: &Path,
    seconds: f64,
    frames: usize,
    fps: f64,
    size: (u32, u32),
) -> Command {
    let mut cmd = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-ss"])
        .arg(format!("{seconds:.3}"))
        .arg("-i")
        .arg(source)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "fps=fps={fps}:round=near,scale={}:{}:flags=area,format=bgra",
            size.0, size.1
        ))
        .arg("-frames:v")
        .arg(frames.to_string())
        .args(["-f", "rawvideo", "-pix_fmt", "bgra"]);
    cmd
}

fn helper_command(helper: &Path, size: (u32, u32), rect: [f64; 4]) -> Command {
    let mut cmd = Command::new(helper);
    cmd.args(["--track", "--width"])
        .arg(size.0.to_string())
        .arg("--height")
        .arg(size.1.to_string())
        .arg("--box")
        .arg(
            rect.iter()
                .map(|v| format!("{v:.5}"))
                .collect::<Vec<_>>()
                .join(","),
        );
    cmd
}

fn parse_boxes(out: &[u8]) -> Result<Vec<TrackedBox>, String> {
    String::from_utf8_lossy(out)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            serde_json::from_str(l.trim()).map_err(|_| {
                "The kino-cutout helper did not answer --track with boxes (an old build?)."
                    .to_string()
            })
        })
        .collect()
}

pub(crate) fn finished(output: std::process::Output, what: &str) -> Result<Vec<u8>, String> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let err = String::from_utf8_lossy(&output.stderr);
    let tail: String = err
        .trim()
        .chars()
        .rev()
        .take(400)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Err(format!(
        "{what} failed: {}",
        if tail.is_empty() { "no message" } else { &tail }
    ))
}

/// Forward: FFmpeg decodes from `at` straight into the helper.
fn forward(
    helper: &Path,
    source: &Path,
    size: (u32, u32),
    fps: f64,
    rect: [f64; 4],
    at: f64,
    to: f64,
) -> Result<Vec<(f64, TrackedBox)>, String> {
    let frames = (((to - at) * fps).round() as usize + 1).max(1);
    let mut decode = decode_command(source, at, frames, fps, size)
        .arg("pipe:1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let pipe = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
    let tracked = helper_command(helper, size, rect)
        .stdin(Stdio::from(pipe))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("The kino-cutout helper did not start: {e}"));
    let decoded = decode.wait_with_output();
    let boxes = parse_boxes(&finished(tracked?, "kino-cutout --track")?)?;
    finished(decoded.map_err(|e| e.to_string())?, "FFmpeg")?;
    Ok(boxes
        .into_iter()
        .enumerate()
        .map(|(i, b)| (at + i as f64 / fps, b))
        .collect())
}

/// Backward: FFmpeg decodes from `from` to `at` into a raw file, then the helper gets those frames
/// last to first. Only one FFmpeg runs at a time.
#[allow(clippy::too_many_arguments)]
fn backward(
    helper: &Path,
    source: &Path,
    size: (u32, u32),
    fps: f64,
    rect: [f64; 4],
    from: f64,
    at: f64,
    work: &Path,
) -> Result<Vec<(f64, TrackedBox)>, String> {
    let frames = ((at - from) * fps).round() as usize + 1;
    if frames < 2 {
        return Ok(Vec::new());
    }
    let start = (at - (frames - 1) as f64 / fps).max(0.0);
    let raw = work.join("back.bgra");
    let decoded = decode_command(source, start, frames, fps, size)
        .arg("-y")
        .arg(&raw)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    finished(decoded, "FFmpeg")?;
    let bytes = size.0 as usize * size.1 as usize * 4;
    let length = std::fs::metadata(&raw)
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    let count = length / bytes;
    let mut child = helper_command(helper, size, rect)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("The kino-cutout helper did not start: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("The helper took no input.")?;
    let raw_path = raw.clone();
    let writer = std::thread::spawn(move || -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom};
        let mut file = std::fs::File::open(&raw_path)?;
        let mut frame = vec![0u8; bytes];
        for index in (0..count).rev() {
            file.seek(SeekFrom::Start((index * bytes) as u64))?;
            file.read_exact(&mut frame)?;
            if stdin.write_all(&frame).is_err() {
                break;
            }
        }
        Ok(())
    });
    let output = child.wait_with_output().map_err(|e| e.to_string());
    let _ = writer.join();
    let _ = std::fs::remove_file(&raw);
    let boxes = parse_boxes(&finished(output?, "kino-cutout --track")?)?;
    // The first line is the `at` frame again (forward has it); the rest go back in time.
    Ok(boxes
        .into_iter()
        .skip(1)
        .enumerate()
        .map(|(i, b)| (start + (count as f64 - 2.0 - i as f64) / fps, b))
        .collect())
}

pub(crate) struct MadeTrack {
    fps: f64,
    pub(crate) frames: Vec<[f64; 6]>,
    seconds: f64,
    cached: bool,
}

/// Follows `rect` (fractions of the picture, top-left origin, where the object is at file second
/// `at`) from file second `from` to `to`, kept on disk by the file's size and modified time, the
/// helper, the Mac and the request (`makeTrack`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_track(
    helper: &Path,
    info: &CutoutEnginesInfo,
    source: &Path,
    cache_dir: &Path,
    video: (u32, u32, f64),
    at: f64,
    from: f64,
    to: f64,
    rect: [f64; 4],
) -> Result<MadeTrack, String> {
    if to - from > MAX_TRACK_SECONDS {
        return Err(format!(
            "A track follows at most {MAX_TRACK_SECONDS} seconds of the clip."
        ));
    }
    let r3 = |v: f64| round(v, 3);
    let (bytes, modified) = file_stamp(source);
    let key = cache_key(&json!({
        "format": TRACK_FORMAT, "file": [bytes, modified.to_string()], "helper": info.version,
        "macOS": info.mac_os.split('.').next(), "at": r3(at), "from": r3(from), "to": r3(to),
        "box": rect.map(r3), "side": TRACK_SIDE,
    }));
    let file = cache_dir.join(format!("{key}.json"));
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(saved) = serde_json::from_str::<Value>(&text)
        && let Ok(frames) = serde_json::from_value::<Vec<[f64; 6]>>(saved["frames"].clone())
        && !frames.is_empty()
    {
        return Ok(MadeTrack {
            fps: saved["fps"].as_f64().unwrap_or(MAX_FPS),
            frames,
            seconds: saved["seconds"].as_f64().unwrap_or(0.0),
            cached: true,
        });
    }
    std::fs::create_dir_all(cache_dir).map_err(|e| e.to_string())?;
    let work = cache_dir.join(format!(".work-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let size = track_size(video.0, video.1);
    let fps = if video.2 > 0.0 {
        video.2.min(MAX_FPS)
    } else {
        MAX_FPS
    };
    let made = (|| {
        let ahead = forward(helper, source, size, fps, rect, at, to)?;
        let behind = if from < at {
            backward(helper, source, size, fps, rect, from, at, &work)?
        } else {
            Vec::new()
        };
        Ok::<_, String>([behind, ahead].concat())
    })();
    let _ = std::fs::remove_dir_all(&work);
    let mut found = made?;
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let r4 = |v: f64| round(v, 4);
    let frames: Vec<[f64; 6]> = found
        .iter()
        .map(|(t, b)| [r3(*t), r4(b.x), r4(b.y), r4(b.w), r4(b.h), round(b.c, 2)])
        .collect();
    if frames.is_empty() {
        return Err("The clip has no frames in that stretch to track.".into());
    }
    let seconds = round(started.elapsed().as_secs_f64(), 1);
    let saved = json!({
        "format": TRACK_FORMAT, "fps": fps, "at": at, "from": from, "to": to, "box": rect,
        "source": { "width": video.0, "height": video.1 }, "frames": frames, "seconds": seconds,
        "credit": "Apple Vision VNTrackObjectRequest (macOS)",
    });
    // Tracked again next time when it cannot be kept.
    let _ = kino_store::atomic::write_atomic_fast(
        &file,
        format!("{saved}\n").as_bytes(),
        kino_store::atomic::FILE_MODE,
    );
    prune(cache_dir, MAX_CACHED_TRACKS);
    Ok(MadeTrack {
        fps,
        frames,
        seconds,
        cached: false,
    })
}

pub(crate) fn number_list(op: &Value, key: &str, len: usize) -> Option<Vec<f64>> {
    let items = op.get(key)?.as_array()?;
    let values: Vec<f64> = items.iter().filter_map(Value::as_f64).collect();
    (values.len() == len && items.len() == len && values.iter().all(|v| v.is_finite()))
        .then_some(values)
}

/// The spots that name a surface, in shares of the picture: one, or the four corners.
fn surface_spots(op: &Value) -> Result<Option<Vec<[f64; 2]>>, String> {
    let wrong = "track surface is one spot [x, y] on flat ground or a flat wall, and corners are the four corners [[x, y], ...] of a flat rectangle, top left first and clockwise, all in % of the source frame.";
    let given = |key: &str| op.get(key).filter(|v| !v.is_null());
    let spots = match (given("surface"), given("corners")) {
        (None, None) => return Ok(None),
        (Some(_), None) => {
            let spot = number_list(op, "surface", 2).ok_or(wrong)?;
            vec![[spot[0], spot[1]]]
        }
        (None, Some(corners)) => serde_json::from_value::<Vec<[f64; 2]>>(corners.clone())
            .ok()
            .filter(|c| c.len() == 4)
            .ok_or(wrong)?,
        (Some(_), Some(_)) => return Err("track takes surface or corners, not both.".into()),
    };
    if spots.iter().flatten().any(|v| !(-20.0..=120.0).contains(v)) {
        return Err(wrong.into());
    }
    Ok(Some(
        spots.iter().map(|[x, y]| [x / 100.0, y / 100.0]).collect(),
    ))
}

/// Finds and follows the surface, or reads what the same request found before.
async fn surface_rows(
    svc: &AgentService,
    file: PathBuf,
    video: (u32, u32, f64),
    spots: &[[f64; 2]],
    [at, from, to]: [f64; 3],
) -> Result<(f64, Followed), String> {
    if to - from > surface_track::MAX_SECONDS {
        return Err(format!(
            "A surface is followed for at most {} s of the clip, and this layer plays {} s: split it and track the part that carries something.",
            surface_track::MAX_SECONDS,
            round(to - from, 1)
        ));
    }
    let started = Instant::now();
    let (w, h) = surface_track::small_size(video.0, video.1);
    let small = |[x, y]: [f64; 2]| [x * w as f64, y * h as f64];
    let pick = match spots {
        [spot] => {
            let near = crate::depth_op::nearness_at(svc, file.clone(), at).await;
            Pick::Spot(
                small(*spot),
                near.map_err(|e| format!("track surface: {e}"))?,
            )
        }
        _ => Pick::Corners(std::array::from_fn(|i| small(spots[i]))),
    };
    let rows = tokio::task::spawn_blocking(move || {
        surface_track::follow_surface(&file, video, &pick, [at.clamp(from, to), from, to])
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("track: {e}."))?;
    Ok((round(started.elapsed().as_secs_f64(), 1), rows))
}

/// Places a followed surface on the scene and keeps it as a track.
fn keep_surface(
    mut document: Document,
    op: &Value,
    index: usize,
    (at, source, seconds): (f64, (f64, f64), f64),
    range: kino_anim::playback::MediaPlaybackRange,
    spots: &[[f64; 2]],
    followed: &Followed,
) -> Result<Reached, String> {
    let scene = scene_of(&mut document, op)?;
    let layer = scene.layers[index].clone();
    let source_at = |t: f64| media_frame_state(&layer, t).source_time;
    let row_at = |second: f64| {
        let begun = followed.rows.partition_point(|r| r.0 <= second + 0.0005);
        followed.rows.get(begun.saturating_sub(1))
    };
    let shown = |t: f64, page: [f64; 2]| -> Option<(Surface, f64)> {
        let (_, to, sure) = row_at(source_at(t))?;
        let [a, b, c, d, e, f] = picture_on_scene(scene, &layer, t, source)?.0;
        let (w, h) = (followed.size.0 as f64, followed.size.1 as f64);
        let place = [a / w, b / w, c / h, d / h, e, f];
        Some((surface_track::on_scene(to, place, page)?, *sure))
    };
    let fps = followed
        .rows
        .windows(2)
        .next()
        .map_or(30.0, |r| 1.0 / (r[1].0 - r[0].0));
    let count = (((range.end - range.start) * fps).floor() as usize + 1).min(MAX_PIN_SAMPLES);
    let times: Vec<f64> = (0..count).map(|i| range.start + i as f64 / fps).collect();
    let off = |t: &f64| (source_at(*t) - at).abs();
    let at_scene = (times.iter().copied())
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or(range.start);
    // A pixel of the surface is a pixel of the scene where and when it was picked.
    let big = shown(at_scene, [1.0, 1.0]).map_or(0.0, |(s, _)| surface_scale(&s));
    if big <= 0.0 {
        return Err(format!(
            "\"{}\" has no size on the scene, so the surface has nowhere to go.",
            label(&layer)
        ));
    }
    let page = followed
        .shape
        .map_or([big, big], |shape| [big * shape.sqrt(), big / shape.sqrt()]);
    let (mut samples, mut surface) = (Vec::with_capacity(count), Vec::with_capacity(count));
    for t in times {
        let Some((row, sure)) = shown(t, page) else {
            continue;
        };
        let half = page.map(|v| {
            if followed.shape.is_some() {
                v / 2.0
            } else {
                50.0
            }
        });
        let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(x, y)| surface_point(&row, x * half[0], y * half[1]));
        let seen: Vec<(f64, f64)> = corners.iter().flatten().copied().collect();
        let span = |of: fn(&(f64, f64)) -> f64| {
            let (low, high) = seen
                .iter()
                .map(of)
                .fold((f64::MAX, f64::MIN), |s, v| (s.0.min(v), s.1.max(v)));
            (high - low).max(0.0)
        };
        samples.push([
            round(t, 3),
            round(row[2], 1),
            round(row[5], 1),
            round(span(|p| p.0), 1),
            round(span(|p| p.1), 1),
            round(sure, 2),
        ]);
        // Six figures: a hundredth of a pixel over a 2000 px layer.
        surface.push(row.map(|v| format!("{v:.6e}").parse().unwrap_or(v)));
    }
    let name = track_name(op, &layer);
    let track = SceneTrack {
        name: name.clone(),
        layer_id: Some(layer.id.clone()),
        src: Some(layer.src.clone()),
        at: Some(at),
        samples: samples.clone(),
        surface: Some(surface),
        page: followed.shape.map(|_| page.map(|v| round(v, 1))),
        camera: None,
        extra: [("atScene".to_string(), json!(at_scene))].into(),
    };
    let pinned = keep_track(scene, track)?;
    let mean = samples.iter().map(|s| s[5]).sum::<f64>() / samples.len().max(1) as f64;
    let what = if spots.len() == 4 {
        format!("a rectangle of {:.0} x {:.0} px", page[0], page[1])
    } else {
        "a flat surface".to_string()
    };
    let mut note = format!(
        "track \"{name}\": {what} leaning {:.0} degrees from the camera, {} frames, confidence {}, {seconds} s; pin {{layer, to:\"{name}\"}} lays a layer on it, middle on the spot, {}",
        followed.lean,
        samples.len(),
        round(mean, 2),
        if spots.len() == 4 {
            "and fill:true stretches it to the corners"
        } else {
            "at its own size there"
        }
    );
    if !pinned.is_empty() {
        note.push_str(&format!("; pinned {} follow it", pinned.join(", ")));
    }
    if followed.slides {
        note.push_str("; the surface is nearly plain, so what lies on it can slide: watch it, or give corners with some of its edges inside");
    }
    let low = low_runs(&samples, 0.3);
    if !low.is_empty() {
        note.push_str(&format!(
            "; lost at {}: what lies on it holds still there (it left the picture, or something covered it)",
            low.join(", ")
        ));
    }
    Ok(Reached {
        document,
        notes: vec![note],
    })
}

/// Places a solved camera on the scene and keeps it as a track.
fn keep_camera(
    mut document: Document,
    op: &Value,
    index: usize,
    source: (f64, f64),
    range: kino_anim::playback::MediaPlaybackRange,
    film: &Filmed,
) -> Result<Reached, String> {
    let scene = scene_of(&mut document, op)?;
    let layer = scene.layers[index].clone();
    let source_at = |t: f64| media_frame_state(&layer, t).source_time;
    let count = ((range.end - range.start) * film.fps).floor() as usize + 1;
    let times: Vec<f64> = (0..count.min(MAX_PIN_SAMPLES))
        .map(|i| round(range.start + i as f64 / film.fps, 4))
        .collect();
    let room = camera_track::room(film, scene, &layer, source, &times, &source_at)
        .ok_or_else(|| format!("\"{}\" has no size on the scene.", label(&layer)))?;
    let whole = [0.0, 0.0, 100.0, 100.0];
    let samples = times.iter().filter_map(|t| {
        let [x0, y0, x1, y1] = subject_on_scene(scene, &layer, *t, whole, source)?;
        Some([*t, (x0 + x1) / 2.0, (y0 + y1) / 2.0, x1 - x0, y1 - y0, 1.0])
    });
    let track = SceneTrack {
        name: track_name(op, &layer),
        layer_id: Some(layer.id.clone()),
        src: Some(layer.src.clone()),
        at: None,
        samples: samples.collect(),
        surface: None,
        page: None,
        camera: Some(room),
        extra: [("picture".to_string(), json!([source.0, source.1]))].into(),
    };
    let mut note = camera_track::told(&track.name, film, times.len());
    let pinned = keep_track(scene, track)?;
    if !pinned.is_empty() {
        note.push_str(&format!("; {} placed again", pinned.join(", ")));
    }
    Ok(Reached {
        document,
        notes: vec![note],
    })
}

fn track_name(op: &Value, layer: &Layer) -> String {
    op.get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} track", label(layer)))
}

/// Keeps the track in the scene, in place of one with its name, whose pins move over to it.
/// Answers the names of those layers.
fn keep_track(scene: &mut Scene, track: SceneTrack) -> Result<Vec<String>, String> {
    let mut tracks = scene.tracks.take().unwrap_or_default();
    tracks.retain(|t| t.name != track.name);
    if tracks.len() >= MAX_TRACKS {
        return Err(format!(
            "A scene keeps at most {MAX_TRACKS} tracks; make one again under an old name to replace it."
        ));
    }
    let mut pinned = Vec::new();
    for index in 0..scene.layers.len() {
        let item = &scene.layers[index];
        let Some(old) = item.pin.as_ref().filter(|p| p.track == track.name) else {
            continue;
        };
        let place = Place::kept(old).filter(|_| track.camera.is_some());
        let pin = match place {
            Some(place) => camera_track::pin_in_room(scene, &track, item, place, old.offset)?,
            None => pin_of(&track, old.offset, old.scale, old.fill.and(track.page)),
        };
        pinned.push(format!("\"{}\"", label(item)));
        scene.layers[index].pin = Some(pin);
    }
    tracks.push(track);
    scene.tracks = Some(tracks);
    Ok(pinned)
}

/// `track {layer, at, point | box | surface | corners, name?}` (`runTrack`).
pub async fn track(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let mut next = doc.clone();
    let scene = scene_of(&mut next, op)?;
    let index = layer_index(scene, op, "track")?;
    let layer = scene.layers[index].clone();
    if layer.layer_type.as_str() != "video" {
        return Err(format!(
            "track follows an object in a video layer; \"{}\" is a {} layer.",
            label(&layer),
            layer.layer_type.as_str()
        ));
    }
    let room = op.get("camera") == Some(&json!(true));
    let given = op.get("at").and_then(Value::as_f64);
    let at = given
        .filter(|v| v.is_finite())
        .or(room.then_some(f64::NAN))
        .ok_or("track needs at: the second of the file where the object is.")?;
    let spots = surface_spots(op)?;
    let rect = match (number_list(op, "box", 4), number_list(op, "point", 2)) {
        _ if spots.is_some() || room => [0.0, 0.0, 100.0, 100.0],
        (Some(b), _) if b[2] > 0.0 && b[3] > 0.0 => [b[0], b[1], b[2], b[3]],
        (None, Some(p)) => {
            let x = (p[0] - POINT_BOX / 2.0).max(0.0);
            let y = (p[1] - POINT_BOX / 2.0).max(0.0);
            [x, y, POINT_BOX.min(100.0 - x), POINT_BOX.min(100.0 - y)]
        }
        _ => {
            return Err(
                "track needs point [x, y] or box [x, y, w, h] in % of the source frame (look {mode:\"source\"} shows it)."
                    .into(),
            );
        }
    };
    let (media_id, file) = library_file(svc, &layer)?;
    let record = svc.media().read_record(&media_id).ok().flatten();
    let known = |key: &str| {
        record
            .as_ref()
            .and_then(|r| r.extra.get(key))
            .and_then(Value::as_u64)
            .filter(|v| *v > 0)
    };
    let file_for_probe = file.clone();
    let probed = tokio::task::spawn_blocking(move || probe_video(&file_for_probe))
        .await
        .map_err(|e| e.to_string())??;
    let (width, height) = match (known("width"), known("height")) {
        (Some(w), Some(h)) => (w as u32, h as u32),
        _ => (probed.0, probed.1),
    };
    if width.max(height) > 2048 {
        return Err(format!(
            "\"{}\" is {width}x{height}; track reads files up to 2048 px (no 4K decoding). Import a 1080p copy and use it.",
            label(&layer)
        ));
    }
    let range = media_playback_range(&layer, scene.duration).ok_or_else(|| {
        format!(
            "\"{}\" does not play in this scene, so there is nothing to track.",
            label(&layer)
        )
    })?;
    let source_at = |t: f64| media_frame_state(&layer, t).source_time;
    let ends = [source_at(range.start), source_at(range.end)];
    let from = ends[0].min(ends[1]).max(0.0);
    let to = ends[0].max(ends[1]);
    if !room && !(at >= from - 0.05 && at <= to + 0.05) {
        return Err(format!(
            "at is a second of the file; \"{}\" plays file seconds {} to {} in this scene, so at must be in that range.",
            label(&layer),
            round(from, 2),
            round(to, 2)
        ));
    }
    let source = (f64::from(width), f64::from(height));
    if room {
        let video = (width, height, probed.2);
        let film = camera_track::film_file(file, video, [from, to.max(from + 0.05)]).await?;
        return keep_camera(next, op, index, source, range, &film);
    }
    if let Some(spots) = spots {
        let end = to.max(from + 0.05);
        let video = (width, height, probed.2);
        let (fps, rows) = surface_rows(svc, file, video, &spots, [at, from, end]).await?;
        return keep_surface(next, op, index, (at, source, fps), range, &spots, &rows);
    }
    let (helper, info) = cutout_helper(svc, "Object tracking", "track")?;
    let cache_dir = svc.config().data_dir.join("cache").join("tracks");
    let start_at = at.clamp(from, to);
    let end = to.max(from + 0.05);
    let fraction = rect.map(|v| v / 100.0);
    let video = (width, height, probed.2);
    let made = tokio::task::spawn_blocking(move || {
        make_track(
            &helper, &info, &file, &cache_dir, video, start_at, from, end, fraction,
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    // One sample a frame of the scene while the layer plays, placed on the scene.
    let step = 1.0 / made.fps;
    let count = (((range.end - range.start) / step).floor() as usize + 1).min(MAX_PIN_SAMPLES);
    let mut samples: Vec<[f64; 6]> = Vec::with_capacity(count);
    for i in 0..count {
        let t = range.start + i as f64 * step;
        let [_, x, y, w, h, c] = file_box_at(&made.frames, source_at(t));
        let Some([x0, y0, x1, y1]) = subject_on_scene(
            scene,
            &layer,
            t,
            [x * 100.0, y * 100.0, w * 100.0, h * 100.0],
            source,
        ) else {
            continue;
        };
        samples.push([
            round(t, 3),
            round((x0 + x1) / 2.0, 1),
            round((y0 + y1) / 2.0, 1),
            round(x1 - x0, 1),
            round(y1 - y0, 1),
            round(c, 2),
        ]);
    }
    if samples.is_empty() {
        return Err(format!(
            "\"{}\" has no size on the scene, so the track has nowhere to go.",
            label(&layer)
        ));
    }
    let name = track_name(op, &layer);
    // The scene time where the file shows `at` (the box the agent gave): the size pin scales from.
    let at_scene_time = samples
        .iter()
        .copied()
        .reduce(|best, s| {
            if (source_at(s[0]) - at).abs() < (source_at(best[0]) - at).abs() {
                s
            } else {
                best
            }
        })
        .map_or(samples[0][0], |s| s[0]);
    let mut extra = std::collections::BTreeMap::new();
    extra.insert("atScene".to_string(), json!(at_scene_time));
    let track = SceneTrack {
        name: name.clone(),
        layer_id: Some(layer.id.clone()),
        src: Some(layer.src.clone()),
        at: Some(at),
        samples: samples.clone(),
        surface: None,
        page: None,
        camera: None,
        extra,
    };
    let pinned = keep_track(scene, track)?;
    let confidence = samples.iter().map(|s| s[5]).sum::<f64>() / samples.len() as f64;
    let mut note = format!(
        "track \"{name}\": {} frames at {} fps, confidence {}, {} s{}",
        samples.len(),
        round(made.fps, 3),
        round(confidence, 2),
        made.seconds,
        if made.cached { " (cached)" } else { "" }
    );
    if !pinned.is_empty() {
        note.push_str(&format!("; pinned {} follow it", pinned.join(", ")));
    }
    let low = low_runs(&samples, 0.3);
    if !low.is_empty() {
        note.push_str(&format!(
            "; confidence under {LOW_CONFIDENCE} at {}: a pin holds its last good place there; track again from a clearer frame (at) or a box on more texture",
            low.join(", ")
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_frames_hold_the_last_good_place_and_runs_name_them() {
        let samples = [
            [0.0, 10.0, 10.0, 4.0, 4.0, 0.2],
            [0.1, 12.0, 10.0, 4.0, 4.0, 0.9],
            [0.2, 50.0, 50.0, 9.0, 9.0, 0.1],
            [0.6, 60.0, 60.0, 9.0, 9.0, 0.1],
            [0.7, 14.0, 10.0, 4.0, 4.0, 0.8],
        ];
        let held = hold_low_frames(&samples);
        assert_eq!(
            held[0][1], 12.0,
            "before any good frame: the first good one"
        );
        assert_eq!(held[2][1..5], [12.0, 10.0, 4.0, 4.0]);
        assert_eq!(held[3][5], 0.1, "confidence is kept");
        assert_eq!(low_runs(&samples, 0.3), vec!["0.2-0.6 s".to_string()]);
        let mid = file_box_at(&samples, 0.15);
        assert!((mid[1] - 31.0).abs() < 1e-9, "{mid:?}");
        assert_eq!(track_size(1920, 1080), (960, 540));
        assert_eq!(track_size(640, 360), (640, 360));
    }
}
