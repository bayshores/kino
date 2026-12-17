//! `stabilize {layer, smooth?, zoom?}` (`backend/agent/stabilize-operation.mjs`,
//! `backend/cutout/stabilize.mjs`): steadies a shaky video layer on this computer. The bundled
//! kino-cutout helper measures how the picture moved from each frame to the next (Apple Vision, with
//! people left out), the plan below smooths the camera path and picks one zoom that hides the edges,
//! and the helper renders the steadied copy (Core Image, sound copied). The copy goes into the media
//! library as "<name> (steady).mp4" and the layer plays it through replace_media, so its place,
//! timing and animations stay. A copy whose worst jerk is above the file's own is not used.

use std::path::Path;
use std::time::Instant;

use kino_ops::{OperationContext, UploadedMediaRecord, apply_operations};
use kino_platform::helpers::CutoutHelper;
use kino_schema::Document;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::AgentService;
use crate::reach_ops::Reached;
use crate::track_op::{cache_key, cutout_helper, file_stamp, library_file, probe_video, prune};

pub const MAX_ZOOM: f64 = 1.15;
pub const DEFAULT_SMOOTH: f64 = 1.0;
const STABILIZE_FORMAT: u32 = 3;
const MOTION_SIDE: u32 = 640;
/// Plans kept on disk (one small JSON file each, naming the library copy); the oldest go first.
const MAX_CACHED_PLANS: usize = 100;

/// One stabilization at a time: each decodes a whole clip and encodes one.
static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

pub fn help() -> &'static str {
    "stabilize {layer, smooth?, zoom?}: steadies a shaky video layer on this computer (Apple Vision measures the camera motion, Core Image moves each frame; files up to 1080p): the camera path is smoothed over smooth seconds (default 1) and one fixed zoom (the least that hides the edges, at most 1.15, or zoom) crops the whole clip; the layer then plays the steadied copy (sound unchanged); the receipt gives src, zoom and jerk before and after (mean and worst, background only, px at 1080p); a copy that jerks worse than the file is not used (kept original)."
}

type Move = [f64; 4];

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// Gaussian smoothing of `values` with `sigma` in samples; the kernel is cut at `radius`.
pub fn gaussian_smooth(values: &[f64], sigma: f64, radius: Option<usize>) -> Vec<f64> {
    if sigma <= 0.0 || values.len() < 2 {
        return values.to_vec();
    }
    let radius = radius.unwrap_or((3.0 * sigma).ceil() as usize) as isize;
    let weights: Vec<f64> = (0..=radius)
        .map(|k| (-((k * k) as f64) / (2.0 * sigma * sigma)).exp())
        .collect();
    let n = values.len() as isize;
    (0..n)
        .map(|i| {
            let (mut sum, mut total) = (0.0, 0.0);
            for k in -radius..=radius {
                let j = i + k;
                if j < 0 || j >= n {
                    continue;
                }
                let w = weights[k.unsigned_abs()];
                sum += values[j as usize] * w;
                total += w;
            }
            sum / total
        })
        .collect()
}

/// The zoom (1 or more) that hides the edges of a frame moved by `correction` [x, y, turn, scale]
/// (about the center, file pixels) in a width x height picture; infinity when no zoom can.
pub fn zoom_needed(correction: Move, width: f64, height: f64) -> f64 {
    let [x, y, turn, scale] = correction;
    let (cos, sin) = ((-turn).cos(), (-turn).sin());
    let halves = [width / 2.0, height / 2.0];
    let rotate = |p: [f64; 2]| [cos * p[0] - sin * p[1], sin * p[0] + cos * p[1]];
    let t = rotate([x, y]);
    let mut most: f64 = 1.0;
    for (a, b) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        let p = rotate([a * halves[0], b * halves[1]]);
        for axis in 0..2 {
            let (alpha, beta, room) = (p[axis], t[axis], halves[axis] * scale);
            if alpha.abs() < 1e-9 {
                if beta.abs() > room {
                    return f64::INFINITY;
                }
                continue;
            }
            let bound = if alpha > 0.0 {
                (room + beta) / alpha
            } else {
                (beta - room) / alpha
            };
            if bound <= 0.0 {
                return f64::INFINITY;
            }
            most = most.min(bound);
        }
    }
    1.0 / most
}

fn shrink(c: Move, k: f64) -> Move {
    [c[0] * k, c[1] * k, c[2] * k, (c[3].ln() * k).exp()]
}

/// Frame-to-frame jerk of the background in px at 1080p: (mean, worst, frame index of the worst).
pub fn jerk_of(moves: &[Move], height: f64) -> (f64, f64, usize) {
    let (mut total, mut worst, mut at) = (0.0, 0.0, 0);
    for i in 2..moves.len() {
        let jerk = (moves[i][0] - moves[i - 1][0]).hypot(moves[i][1] - moves[i - 1][1])
            * (1080.0 / height);
        total += jerk;
        if jerk > worst {
            worst = jerk;
            at = i;
        }
    }
    (
        total / (moves.len().saturating_sub(2).max(1)) as f64,
        worst,
        at,
    )
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// A move more than 3 times the local median size (half a second either side, and at least 3 px)
/// away from the local median move is replaced by that median move. Returns the moves and how many
/// were replaced.
pub fn reject_jumps(moves: &[Move], fps: f64) -> (Vec<Move>, usize) {
    let reach = ((fps / 2.0).round() as usize).max(2);
    let mut rejected = 0;
    let kept = moves
        .iter()
        .enumerate()
        .map(|(i, m)| {
            if i == 0 {
                return *m;
            }
            let near = &moves[i.saturating_sub(reach).max(1)..(i + reach + 1).min(moves.len())];
            let center: Move = std::array::from_fn(|a| median(near.iter().map(|n| n[a]).collect()));
            let spread = median(
                near.iter()
                    .map(|n| (n[0] - center[0]).hypot(n[1] - center[1]))
                    .collect(),
            );
            if (m[0] - center[0]).hypot(m[1] - center[1]) <= (3.0f64).max(3.0 * spread) {
                *m
            } else {
                rejected += 1;
                center
            }
        })
        .collect();
    (kept, rejected)
}

pub struct Plan {
    pub corrections: Vec<Move>,
    pub zoom: f64,
    pub shrunk: f64,
}

/// From the frame-to-frame moves, the correction for every frame and the one zoom for the clip;
/// shrunk is the share of frames whose correction had to be made smaller to fit the zoom.
pub fn plan_stabilize(
    moves: &[Move],
    width: f64,
    height: f64,
    fps: f64,
    smooth: f64,
    zoom: Option<f64>,
) -> Plan {
    let sigma = (smooth * fps / 2.0).max(0.5);
    let mut path: Vec<Move> = vec![[0.0; 4]];
    for m in moves.iter().skip(1) {
        let last = path[path.len() - 1];
        let scale = if m[3] > 0.0 { m[3] } else { 1.0 };
        path.push([
            last[0] + m[0],
            last[1] + m[1],
            last[2] + m[2],
            last[3] + scale.ln(),
        ]);
    }
    let cap = zoom.unwrap_or(MAX_ZOOM);
    let fit = |c: Move| {
        if zoom_needed(c, width, height) <= cap {
            return 1.0;
        }
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..20 {
            let mid = (low + high) / 2.0;
            if zoom_needed(shrink(c, mid), width, height) <= cap {
                low = mid;
            } else {
                high = mid;
            }
        }
        low
    };
    let smooth_axes = |points: &[Move]| -> [Vec<f64>; 4] {
        std::array::from_fn(|a| {
            gaussian_smooth(
                &points.iter().map(|p| p[a]).collect::<Vec<_>>(),
                sigma,
                None,
            )
        })
    };
    let to_corrections = |target: &[Vec<f64>; 4]| -> Vec<Move> {
        path.iter()
            .enumerate()
            .map(|(i, p)| {
                [
                    target[0][i] - p[0],
                    target[1][i] - p[1],
                    target[2][i] - p[2],
                    (target[3][i] - p[3]).exp(),
                ]
            })
            .collect()
    };
    let mut target = smooth_axes(&path);
    for _ in 0..8 {
        let inside: Vec<Move> = to_corrections(&target)
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let [x, y, turn, scale] = shrink(c, fit(c));
                [
                    path[i][0] + x,
                    path[i][1] + y,
                    path[i][2] + turn,
                    path[i][3] + scale.ln(),
                ]
            })
            .collect();
        target = smooth_axes(&inside);
    }
    let raw = to_corrections(&target);
    let fits: Vec<f64> = raw.iter().map(|c| fit(*c)).collect();
    let reach = (sigma.round() as usize).max(1);
    let floor: Vec<f64> = (0..fits.len())
        .map(|i| {
            fits[i.saturating_sub(reach)..(i + reach + 1).min(fits.len())]
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min)
        })
        .collect();
    let share: Vec<f64> = gaussian_smooth(&floor, reach as f64 / 2.0, Some(reach))
        .into_iter()
        .enumerate()
        .map(|(i, v)| v.min(fits[i]))
        .collect();
    let corrections: Vec<Move> = raw
        .iter()
        .zip(&share)
        .map(|(c, s)| shrink(*c, *s))
        .collect();
    let needed = corrections
        .iter()
        .map(|c| zoom_needed(*c, width, height))
        .fold(1.0, f64::max);
    let used = zoom.unwrap_or_else(|| cap.min((needed * 1000.0).ceil() / 1000.0));
    Plan {
        corrections,
        zoom: used,
        shrunk: share.iter().filter(|v| **v < 0.95).count() as f64 / share.len().max(1) as f64,
    }
}

/// The helper's moves, with any move Vision got badly wrong (over a quarter of the picture, a 10%
/// zoom or 0.2 rad in one frame) counted as no move.
async fn motion_of(helper: &CutoutHelper, file: &Path) -> Result<Vec<Move>, String> {
    let samples = helper
        .stabilize_motion(file, MOTION_SIDE, None)
        .await
        .map_err(|e| format!("kino-cutout --stabilize failed: {e}"))?;
    Ok(samples
        .into_iter()
        .map(|s| {
            let m = [s.x, s.y, s.rotation_rad, s.scale];
            let sane = m.iter().all(|v| v.is_finite())
                && m[0].abs() < 480.0
                && m[1].abs() < 270.0
                && m[2].abs() < 0.2
                && (m[3] - 1.0).abs() < 0.1;
            if sane { m } else { [0.0, 0.0, 0.0, 1.0] }
        })
        .collect())
}

fn uploaded(record: &kino_store::MediaRecord) -> Option<UploadedMediaRecord> {
    serde_json::to_value(record)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
}

fn base_name(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && ext.len() <= 5 => base,
        _ => name,
    }
}

/// `stabilize {layer, smooth?, zoom?}` (`runStabilize`).
pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("stabilize needs layer: a video layer's name or code.")?;
    let layer = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.layers.iter().find(|l| l.id == layer_id))
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    if layer.layer_type.as_str() != "video" {
        return Err(format!(
            "stabilize steadies a video layer; \"{name}\" is a {} layer.",
            layer.layer_type.as_str()
        ));
    }
    let smooth = match op.get("smooth") {
        None | Some(Value::Null) => DEFAULT_SMOOTH,
        Some(v) => v
            .as_f64()
            .filter(|s| s.is_finite() && *s > 0.0 && *s <= 10.0)
            .ok_or("stabilize smooth is seconds, above 0 and up to 10.")?,
    };
    let zoom = match op.get("zoom") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|z| (1.0..=MAX_ZOOM).contains(z))
                .ok_or(format!("stabilize zoom is from 1 to {MAX_ZOOM}."))?,
        ),
    };
    let (media_id, file) = library_file(svc, layer)?;
    let probe_file = file.clone();
    let (width, height, fps) = tokio::task::spawn_blocking(move || probe_video(&probe_file))
        .await
        .map_err(|e| e.to_string())??;
    if width.max(height) > 1920 || width.min(height) > 1080 {
        return Err(format!(
            "The clip is {width}x{height}; stabilize reads files up to 1080p (no 4K decoding). Import a 1080p copy and stabilize that."
        ));
    }
    let svc_for_helper = svc.clone();
    let (helper_path, info) = tokio::task::spawn_blocking(move || {
        cutout_helper(&svc_for_helper, "Stabilization", "stabilize")
    })
    .await
    .map_err(|e| e.to_string())??;
    if info.version.parse::<u32>().unwrap_or(0) < 4 {
        return Err("The kino-cutout helper is older than stabilize; a newer kino.app carries one that can.".into());
    }
    let record = svc.media().read_record(&media_id).ok().flatten();
    let file_name = record
        .as_ref()
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| name.clone());

    let _turn = ONE_AT_A_TIME.lock().await;
    let (bytes, modified) = file_stamp(&file);
    let key = cache_key(&json!({
        "format": STABILIZE_FORMAT, "file": [media_id, bytes, modified.to_string()],
        "helper": info.version, "macOS": info.mac_os.split('.').next(), "smooth": smooth, "zoom": zoom,
    }));
    let cache_dir = svc.config().data_dir.join("cache").join("stabilize");
    let saved_path = cache_dir.join(format!("{key}.json"));
    let saved: Option<Value> = std::fs::read_to_string(&saved_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let known_copy = saved.as_ref().and_then(|s| {
        let id = s["mediaId"].as_str()?;
        svc.media().read_record(id).ok().flatten()
    });
    let (made, copy, cached) = match (saved, known_copy) {
        (Some(s), copy) if copy.is_some() || s["worse"] == json!(true) => (s, copy, true),
        _ => {
            let fresh = steady_copy(
                svc,
                doc,
                &helper_path,
                &file,
                &file_name,
                (width, height, fps),
                smooth,
                zoom,
            )
            .await?;
            std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
            let temp = cache_dir.join(format!(".{key}.tmp"));
            if std::fs::write(&temp, format!("{}\n", fresh.0)).is_ok() {
                let _ = std::fs::rename(&temp, &saved_path);
            }
            prune(&cache_dir, MAX_CACHED_PLANS);
            (fresh.0, fresh.1, false)
        }
    };
    let jerk = |when: &str, key: &str| made["jerk"][when][key].as_f64().unwrap_or(0.0);
    let seconds = made["seconds"].as_f64().unwrap_or(0.0);
    let Some(copy) = copy else {
        return Ok(Reached {
            document: doc.clone(),
            notes: vec![format!(
                "stabilize \"{name}\": kept original; jerk before {} mean, {} worst, after {} mean, {} worst (px at 1080p), {seconds} s: the steadied copy's worst jerk ({} px at {} s of the file) is above the file's own ({} px), so \"{name}\" keeps its file; try another smooth or zoom",
                jerk("before", "mean"),
                jerk("before", "worst"),
                jerk("after", "mean"),
                jerk("after", "worst"),
                jerk("after", "worst"),
                jerk("after", "at"),
                jerk("before", "worst"),
            )],
        });
    };
    let new_media = uploaded(&copy).ok_or("The steadied copy's record could not be read.")?;
    let mut media_by_id = std::collections::HashMap::new();
    if let Some(prev) = record.as_ref().and_then(uploaded) {
        media_by_id.insert(prev.id.clone(), prev);
    }
    let src = new_media.src.clone();
    media_by_id.insert(new_media.id.clone(), new_media.clone());
    let ctx = OperationContext {
        media_by_id,
        ..Default::default()
    };
    let steps = vec![
        json!({ "type": "replace_media", "sceneId": scene_id, "layerId": layer_id, "mediaId": new_media.id }),
    ];
    let applied = apply_operations(doc, &steps, &ctx).map_err(|e| e.to_string())?;
    let used_zoom = made["zoom"].as_f64().unwrap_or(1.0);
    let mut note = format!(
        "stabilize \"{name}\": plays {src} at zoom {used_zoom}; jerk before {} mean, {} worst, after {} mean, {} worst (px at 1080p), {seconds} s{}",
        jerk("before", "mean"),
        jerk("before", "worst"),
        jerk("after", "mean"),
        jerk("after", "worst"),
        if cached { " (cached)" } else { "" }
    );
    let shrunk = made["shrunk"].as_f64().unwrap_or(0.0);
    if shrunk > 0.2 {
        note.push_str(&format!(
            "; the shake was too big to remove fully in {}% of frames at this zoom; a larger zoom (up to {MAX_ZOOM}) steadies more",
            (shrunk * 100.0).round()
        ));
    }
    Ok(Reached {
        document: applied.document,
        notes: vec![note],
    })
}

/// Measures, plans, renders and measures again; a copy that is not worse goes into the library.
/// Returns the saved facts and the library record (None when the copy was worse).
#[allow(clippy::too_many_arguments)]
async fn steady_copy(
    svc: &AgentService,
    doc: &Document,
    helper_path: &Path,
    file: &Path,
    file_name: &str,
    video: (u32, u32, f64),
    smooth: f64,
    zoom: Option<f64>,
) -> Result<(Value, Option<kino_store::MediaRecord>), String> {
    let (width, height, fps) = (f64::from(video.0), f64::from(video.1), video.2);
    let fps = if fps > 0.0 { fps } else { 30.0 };
    let helper = CutoutHelper::new(helper_path);
    let started = Instant::now();
    let moves = motion_of(&helper, file).await?;
    if moves.len() < 2 {
        return Err("The clip has fewer than 2 frames, so there is nothing to steady.".into());
    }
    let (steady, rejected) = reject_jumps(&moves, fps);
    let plan = plan_stabilize(&steady, width, height, fps, smooth, zoom);
    let work = svc
        .config()
        .data_dir
        .join("cache")
        .join(format!(".stabilize-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = async {
        let lines: Vec<String> = plan
            .corrections
            .iter()
            .map(|c| format!("{:.3} {:.3} {:.6} {:.6}", c[0], c[1], c[2], c[3]))
            .collect();
        let transforms = work.join("transforms.txt");
        std::fs::write(&transforms, lines.join("\n")).map_err(|e| e.to_string())?;
        let output = work.join(format!("{} (steady).mp4", base_name(file_name)));
        helper
            .stabilize_render(file, &output, &transforms, plan.zoom, None)
            .await
            .map_err(|e| format!("kino-cutout --stabilize failed: {e}"))?;
        let after = motion_of(&helper, &output).await?;
        let jerk = |list: &[Move]| {
            let (mean, worst, at) = jerk_of(list, height);
            json!({ "mean": round(mean, 2), "worst": round(worst, 2), "at": round(at as f64 / fps, 2) })
        };
        let (before, later) = (jerk(&moves), jerk(&after));
        let worse = later["worst"].as_f64() > before["worst"].as_f64();
        let mut facts = json!({
            "format": STABILIZE_FORMAT, "width": video.0, "height": video.1, "fps": fps,
            "frames": moves.len(), "smooth": smooth, "zoom": plan.zoom, "shrunk": round(plan.shrunk, 2),
            "rejected": rejected, "jerk": { "before": before, "after": later }, "worse": worse,
            "seconds": round(started.elapsed().as_secs_f64(), 1),
            "credit": "Apple Vision VNHomographicImageRegistrationRequest, Core Image, AVFoundation (macOS)",
        });
        if worse {
            return Ok((facts, None));
        }
        let name = format!("{} (steady).mp4", base_name(file_name));
        let made = crate::media_import::import_for_project(svc, &output, Some(&name), Some(doc.id.clone()))
            .await
            .map_err(|e| e.to_string())?;
        facts["mediaId"] = json!(made.record.id);
        Ok((facts, Some(made.record)))
    }
    .await;
    let _ = std::fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shaky_pan_plans_a_smooth_path_inside_one_zoom() {
        // A steady 4 px a frame pan with a 12 px jolt every other frame.
        let moves: Vec<Move> = (0..60)
            .map(|i| {
                let jolt = if i % 2 == 0 { 12.0 } else { -12.0 };
                [4.0 + jolt, 0.0, 0.0, 1.0]
            })
            .collect();
        let plan = plan_stabilize(&moves, 1920.0, 1080.0, 30.0, 1.0, None);
        assert_eq!(plan.corrections.len(), 60);
        assert!(plan.zoom > 1.0 && plan.zoom <= MAX_ZOOM, "{}", plan.zoom);
        // Applying the corrections removes the jolt: the frame-to-frame jerk drops from 24 px.
        let steadied: Vec<Move> = (0..60)
            .map(|i| {
                let before = if i == 0 {
                    0.0
                } else {
                    plan.corrections[i - 1][0]
                };
                [moves[i][0] + plan.corrections[i][0] - before, 0.0, 0.0, 1.0]
            })
            .collect();
        assert_eq!(jerk_of(&moves, 1080.0).1, 24.0);
        assert!(jerk_of(&steadied, 1080.0).1 < 1.0, "{steadied:?}");
        assert!((zoom_needed([96.0, 0.0, 0.0, 1.0], 1920.0, 1080.0) - 1.0 / 0.9).abs() < 1e-9);
        let (kept, rejected) = reject_jumps(
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [90.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
            ],
            4.0,
        );
        assert_eq!((rejected, kept[3][0]), (1, 1.0));
    }
}
